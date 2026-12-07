import contextlib
import io
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from scripts import sql_fmt


class FormatSqlTests(unittest.TestCase):
    def assert_format(self, before, after):
        self.assertEqual(sql_fmt.format_sql(before), after)
        self.assertEqual(sql_fmt.format_sql(after), after)
        sql_fmt.verify_token_equivalence(before, after)

    def test_select_lists_alias_display_width_and_header(self):
        self.assert_format(
            '-- Access path: t\r\n\r\nselect "한" as a, round(x, 2) as b from t, u '
            'group by "한", round(x, 2) order by a, b;  \r\n\r\n',
            '-- Access path: t\n\nSELECT   "한"        AS a\n'
            '       , round(x, 2) AS b\nFROM     t\n       , u\n'
            'GROUP BY "한"\n       , round(x, 2)\nORDER BY a\n       , b\n;\n',
        )

    def test_cte_join_and_locking(self):
        self.assert_format(
            'with c as (select id from t) select c.id from c left outer join u '
            'on u.id = c.id for update of u.id skip locked',
            'WITH c AS\n    (SELECT   id\n     FROM     t\n    )\n'
            'SELECT     c.id\nFROM       c LEFT OUTER JOIN u\n'
            'ON         u.id = c.id\nFOR UPDATE of u.id skip locked\n',
        )

    def test_join_chain(self):
        self.assert_format(
            'select t.id from t cross join u join v on v.id = u.id '
            'right outer join w on w.id = v.id',
            'SELECT           t.id\nFROM             t CROSS JOIN u\n'
            'JOIN             v\nON               v.id = u.id\n'
            'RIGHT OUTER JOIN w\nON               w.id = v.id\n',
        )

    def test_update_case_between_and_returning(self):
        self.assert_format(
            'update t set a = case when x=1 or x=2 then 3 end, b  = coalesce(:b, b) '
            'where id between 1 and 2 and x >= :x returning b into :out',
            'UPDATE    t\nSET       a  = case when x=1 or x=2 then 3 end\n'
            '        , b  = coalesce(:b, b)\nWHERE     1=1\nAND       id between 1 and 2\n'
            'AND       x  >= :x\nRETURNING b\nINTO      :out\n',
        )

    def test_set_assignment_alignment(self):
        self.assert_format(
            "update t set ended_at = :ended, end_reason = coalesce(:reason, 'a=b');",
            "UPDATE   t\nSET      ended_at   = :ended\n"
            "       , end_reason = coalesce(:reason, 'a=b')\n;\n",
        )

    def test_predicate_operator_alignment(self):
        self.assert_format(
            "select a from t where a = 'x>=y' and longer = 2 and x >= 3 "
            "or z not in (1, 2) and (p = 1 or q = 2)",
            "SELECT   a\nFROM     t\nWHERE    a      = 'x>=y'\nAND      longer = 2\n"
            "AND      x      >= 3\nOR       z      not in (1, 2)\n"
            "AND      (p = 1 or q = 2)\n",
        )

    def test_select_join_and_where_share_operator_column(self):
        self.assert_format(
            'select t.id from t join u on u.id = t.id where t.longer is null '
            'and t.x > 3 and u.y = 2',
            'SELECT   t.id\nFROM     t JOIN u\nON       u.id     = t.id\n'
            'WHERE    1=1\nAND      t.longer is null\nAND      t.x      > 3\nAND      u.y      = 2\n',
        )

    def test_update_set_and_where_share_operator_column(self):
        self.assert_format(
            'update t set longer = 1, b = 2 where 1 = 1 and id = 3 and x = 4',
            'UPDATE   t\nSET      longer = 1\n       , b      = 2\n'
            'WHERE    1=1\nAND      id     = 3\nAND      x      = 4\n',
        )

    def test_where_single_condition(self):
        self.assert_format(
            'select col from t where col = :val',
            'SELECT   col\nFROM     t\nWHERE    col = :val\n',
        )

    def test_delete_where_with_nested_or(self):
        self.assert_format(
            'delete from t where (x = 1 or x = 2) and y = 3',
            'DELETE FROM t\nWHERE       1=1\nAND         (x = 1 or x = 2)\nAND         y = 3\n',
        )

    def test_guard_rejects_mutations_alongside_where_insertion(self):
        original = 'select x from t where x = 2 and y = 3'
        canonical = 'select x from t where 1=1 and x = 2 and y = 3'
        for mutated in (
            canonical.replace('x = 2', 'x = 3'),
            canonical.replace('1=1', '1=2'),
            canonical.replace('1=1 and', '1=1 or'),
            canonical.replace('1=1 and', '1=1 and 1=1 and'),
        ):
            with self.subTest(mutated=mutated), self.assertRaises(ValueError):
                sql_fmt.verify_token_equivalence(original, mutated)
        with self.assertRaises(ValueError):
            sql_fmt.verify_token_equivalence(canonical, original)
        for predicate in ('x = 2', 'x = 2 or y = 3', '1=1 /* keep */ and x = 2'):
            original = 'select x from t where ' + predicate
            formatted = 'select x from t where 1=1 and ' + predicate
            with self.subTest(predicate=predicate), self.assertRaises(ValueError):
                sql_fmt.verify_token_equivalence(original, formatted)

    def test_insert_values_and_select(self):
        self.assert_format(
            'insert into t (a,b) values (coalesce(:a, 1), :b)',
            'INSERT INTO t (a\n             , b\n              )\n'
            'VALUES      (coalesce(:a, 1)\n           , :b\n            )\n',
        )
        self.assert_format(
            'insert into t (a) select x from u;',
            'INSERT INTO t (a)\nSELECT   x\nFROM     u\n;\n',
        )

    def test_delete_and_set_operations(self):
        self.assert_format(
            'delete from t where id in (1, 2) or id = :id returning id into :out;',
            'DELETE FROM t\nWHERE       id in (1, 2)\nOR          id = :id\n'
            'RETURNING   id\nINTO        :out\n;\n',
        )
        self.assert_format(
            'select a from t union all select b from u intersect select c from v '
            'minus select d from w offset 1 rows fetch first 2 rows only',
            'SELECT    a\nFROM      t\nUNION ALL\nSELECT    b\nFROM      u\nINTERSECT\n'
            'SELECT   c\nFROM     v\nMINUS\nSELECT   d\nFROM     w\nOFFSET   1 rows\n'
            'FETCH    first 2 rows only\n',
        )

    def test_normalization_only(self):
        for statement in (
            'CREATE TABLE t (a NUMBER);', 'ALTER TABLE t DROP COLUMN a;', 'DROP TABLE t;',
            'BEGIN\n    p();\nEND;\n/', 'DECLARE\n    x NUMBER;\nBEGIN NULL; END;\n/',
            'SET SERVEROUTPUT ON\nSELECT 1 FROM dual;', 'WHENEVER SQLERROR EXIT FAILURE',
            'SELECT 1 FROM dual\nSET DEFINE OFF',
            'MERGE INTO t USING u ON (t.a=u.a)\nWHEN MATCHED THEN UPDATE SET t.b=u.b',
            'INSERT INTO t VALUES (1)\n/\nINSERT INTO t VALUES (2)\n/',
        ):
            with self.subTest(statement=statement):
                before = statement.replace('\n', ' \r\n').replace('    ', '\t') + '\t \r\n\r\n'
                self.assert_format(before, statement + '\n')

    def test_preserve_comment_and_literal_whitespace(self):
        sql = "-- header\t  \nSELECT   q'[a\r\n\tb  ]' /* c\t */\nFROM     dual\n"
        self.assert_format(sql, sql)

    def test_guard_falls_back_and_logs(self):
        before = 'SELECT  a FROM t \r\n'
        with patch.object(sql_fmt, 'format_statement', return_value='SELECT b FROM t'):
            with self.assertLogs(level='WARNING') as messages:
                self.assertEqual(sql_fmt.format_sql(before, source='test.sql'), 'SELECT  a FROM t\n')
        self.assertIn('test.sql: using whitespace normalization: SQL token 2 differs', messages.output[0])

    def test_guard_accepts_only_whitespace_and_word_case_changes(self):
        before = '''select q'[x, '' --]', nq'!x;!', n'a''b', "A""B", :bind, :"Lit",
                    1.2e-3f, .4D from t where a>=b and c<=d and e<>f and g!=h
                    and x||y = z /* comment */ -- last comment
                    :x:=1, y=>2;'''
        sql_fmt.verify_token_equivalence(before, before.replace('select ', 'SELECT\n').replace('a>=b', 'a >= b'))
        for old, new in (
            ('>=', '> ='), ('<=', '< ='), ('<>', '< >'), ('!=', '! ='), ('||', '| |'),
            (':=', ': ='), ('=>', '= >'), ('1.2e-3f', '1.2e -3f'), ('.4D', '. 4D'),
            (':bind', ':BIND'), (':"Lit"', ': "Lit"'), ('"A""B"', '"a""B"'),
            ('q\'[x,', 'q\'[y,'), ('nq\'!x;', 'nq\'!y;'), ("n'a''b'", "n'A''b'"),
            ('/* comment */', '/* Comment */'), ('-- last comment', '-- last comment '),
            ('comment\n', 'comment '), ('2;', '2'), ('2;', '2;;'),
        ):
            with self.subTest(old=old, new=new), self.assertRaises(ValueError):
                sql_fmt.verify_token_equivalence(before, before.replace(old, new))

    def test_semicolon_and_comments_between_statements(self):
        self.assert_format(
            '/* preamble */\nselect a from t; -- next\nupdate t set a=2; -- end',
            '/* preamble */\nSELECT   a\nFROM     t\n;\n-- next\n'
            'UPDATE   t\nSET      a=2\n;\n-- end\n',
        )

    def test_unicode_case_expansion_cannot_replace_an_identifier(self):
        with self.assertRaises(ValueError):
            sql_fmt.verify_token_equivalence('select ß from t', 'select SS from t')

    def test_cli_continues_after_unverifiable_file(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            bad = root / 'a.sql'
            good = root / 'b.sql'
            bad.write_bytes(b"select q'[oops")
            good.write_bytes(b'select x from t')
            with patch('sys.argv', ['sql_fmt', '--fix', str(root)]):
                with self.assertLogs(level='ERROR'), contextlib.redirect_stdout(io.StringIO()):
                    self.assertEqual(sql_fmt.main(), 2)
            self.assertEqual(bad.read_bytes(), b"select q'[oops")
            self.assertEqual(good.read_bytes(), b'SELECT   x\nFROM     t\n')

    def test_cli_recurses_skips_and_deduplicates(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for name in ('nested', '.git', 'target', '__pycache__'):
                (root / name).mkdir()
                (root / name / 'test.sql').write_bytes(b'select a from t')
            path = root / 'nested' / 'test.sql'
            (root / 'link.sql').symlink_to(path)
            for mode, status, output in (
                ('--check', 1, 'first formatting mismatch'), ('--diff', 0, '+SELECT'),
                ('--fix', 0, 'Reformatted 1 of 1'), ('--check', 0, ''),
            ):
                with self.subTest(mode=mode), patch('sys.argv', ['sql_fmt', mode, str(root), str(path)]):
                    with contextlib.redirect_stdout(io.StringIO()) as stdout:
                        self.assertEqual(sql_fmt.main(), status)
                    if output:
                        self.assertIn(output, stdout.getvalue())
                    else:
                        self.assertEqual(stdout.getvalue(), '')
            self.assertEqual(path.read_bytes(), b'SELECT   a\nFROM     t\n')
            for skipped in ('.git', 'target', '__pycache__'):
                self.assertEqual((root / skipped / 'test.sql').read_bytes(), b'select a from t')
