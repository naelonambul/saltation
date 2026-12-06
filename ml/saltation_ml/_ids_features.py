"""Silver snapshot inputs for the offline IDS baseline."""

import hashlib
from datetime import datetime, timedelta
from pathlib import Path

import numpy as np
import pyarrow as pa
import pyarrow.compute as pc
import pyarrow.parquet as pq

FEATURES = (
    "connection_count_1m",
    "distinct_dst_ips",
    "distinct_dst_ports",
    "total_orig_bytes",
    "total_resp_bytes",
    "mean_duration",
    "max_duration",
    "failed_conn_ratio",
    "alert_count_1m",
    "distinct_sid_count",
    "mean_duration_missing",
    "max_duration_missing",
)

_KEYS = ("window_start", "sensor", "source_host")
_TIMES = ("window_start", "window_end", "max_observed_time", "feature_ready_time")
_TIMESTAMP = pa.timestamp("us", tz="UTC")


def load_snapshot(directory: Path) -> tuple[pa.Table, list[dict[str, str]]]:
    directory = directory.resolve()
    iceberg_data = any(
        p.name == "data" and (p.parent / "metadata").is_dir() for p in (directory, *directory.parents)
    )
    if iceberg_data or (directory / "metadata").is_dir():
        raise ValueError("expected a materialized snapshot export, found an Iceberg table")
    tables = []
    files = []
    for path in sorted(directory.rglob("*.parquet"), key=lambda p: p.relative_to(directory).as_posix()):
        data = path.read_bytes()
        table = pq.ParquetFile(pa.BufferReader(data)).read()
        if tables:
            names = tables[0].column_names
            if set(table.column_names) != set(names):
                raise ValueError(f"inconsistent snapshot columns in {path}")
            table = table.select(names)
        tables.append(table)
        files.append({
            "path": path.relative_to(directory).as_posix(),
            "sha256": hashlib.sha256(data).hexdigest(),
        })
    if not tables:
        raise ValueError(f"no snapshot Parquet files in {directory}")
    return pa.concat_tables(tables), files


def _column(table: pa.Table, name: str, expected: pa.DataType, *, nullable: bool = False) -> pa.ChunkedArray:
    if name not in table.column_names:
        raise ValueError(f"missing column {name}")
    column = table[name]
    if column.type != expected:
        raise ValueError(f"{name} must have type {expected}, found {column.type}")
    if column.null_count and not nullable:
        raise ValueError(f"unexpected null in {name}")
    return column


def split(table: pa.Table, cutoff: datetime) -> tuple[pa.Table, pa.Table]:
    if cutoff.utcoffset() != timedelta(0):
        raise ValueError("split cutoff must be an explicit UTC datetime")
    for name in ("sensor", "source_host"):
        _column(table, name, pa.string())
    start, end, observed, ready = (_column(table, name, _TIMESTAMP) for name in _TIMES)
    start_us = start.cast(pa.int64()).to_numpy()
    end_us = end.cast(pa.int64()).to_numpy()
    minute_us = 60_000_000
    if np.any(start_us % minute_us) or np.any(end_us - start_us != minute_us):
        raise ValueError("expected minute-aligned one-minute windows")
    if not ready.equals(pc.if_else(pc.greater(observed, end), observed, end)):
        raise ValueError("feature_ready_time must equal max(window_end, max_observed_time)")
    if table.group_by(list(_KEYS)).aggregate([]).num_rows != table.num_rows:
        raise ValueError("duplicate snapshot window keys")

    before_cutoff = pc.less_equal(ready, pa.scalar(cutoff, type=_TIMESTAMP))
    train = table.filter(before_cutoff)
    held = table.filter(pc.invert(before_cutoff))
    if not train.num_rows or not held.num_rows:
        raise ValueError("split requires both training and held-out rows")
    order = [(name, "ascending") for name in _KEYS]
    return train.sort_by(order), held.sort_by(order)


def matrix(table: pa.Table) -> np.ndarray:
    values = np.empty((table.num_rows, len(FEATURES)), dtype=np.float32)
    for index, name in enumerate(FEATURES[:10]):
        duration = name in ("mean_duration", "max_duration")
        dtype = pa.float64() if duration or name == "failed_conn_ratio" else pa.int64()
        column = _column(table, name, dtype, nullable=duration)
        if duration:
            values[:, FEATURES.index(f"{name}_missing")] = column.is_null().to_numpy()
            column = column.fill_null(0.0)
        with np.errstate(over="ignore", invalid="ignore"):
            values[:, index] = column.to_numpy()
        if not np.isfinite(values[:, index]).all():
            raise ValueError(f"{name} contains a nonfinite value or overflows float32")
    return values
