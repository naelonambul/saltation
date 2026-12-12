use serde::Deserialize;

pub const FEATURES: [&str; 12] = [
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
];

#[derive(Clone, Debug, Deserialize)]
pub struct SecurityWindowInput {
    pub connection_count_1m: i64,
    pub distinct_dst_ips: i64,
    pub distinct_dst_ports: i64,
    pub total_orig_bytes: i64,
    pub total_resp_bytes: i64,
    #[serde(deserialize_with = "Option::deserialize")]
    pub mean_duration: Option<f64>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub max_duration: Option<f64>,
    pub failed_conn_ratio: f64,
    pub alert_count_1m: i64,
    pub distinct_sid_count: i64,
}

impl SecurityWindowInput {
    pub fn features(&self) -> Result<[f32; 12], String> {
        if [
            self.connection_count_1m,
            self.distinct_dst_ips,
            self.distinct_dst_ports,
            self.total_orig_bytes,
            self.total_resp_bytes,
            self.alert_count_1m,
            self.distinct_sid_count,
        ]
        .into_iter()
        .any(|v| v < 0)
        {
            return Err("negative count or byte total".into());
        }
        if !(0.0..=1.0).contains(&self.failed_conn_ratio) {
            return Err("failed_conn_ratio outside [0,1]".into());
        }
        let mean = self.mean_duration.unwrap_or(0.0);
        let max = self.max_duration.unwrap_or(0.0);
        if mean < 0.0 || max < 0.0 {
            return Err("negative duration".into());
        }
        let missing_mean = self.mean_duration.is_none();
        let missing_max = self.max_duration.is_none();
        let row = [
            self.connection_count_1m as f32,
            self.distinct_dst_ips as f32,
            self.distinct_dst_ports as f32,
            self.total_orig_bytes as f32,
            self.total_resp_bytes as f32,
            mean as f32,
            max as f32,
            self.failed_conn_ratio as f32,
            self.alert_count_1m as f32,
            self.distinct_sid_count as f32,
            u8::from(missing_mean) as f32,
            u8::from(missing_max) as f32,
        ];
        if row.iter().any(|v| !v.is_finite()) {
            return Err("nonfinite feature or float32 overflow".into());
        }
        Ok(row)
    }
}
