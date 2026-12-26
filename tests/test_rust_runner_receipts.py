"""Python coordinator tests; these fixtures are libtest transcripts, not Rust compilation."""
import contextlib
import io
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'scripts'))
import rust_tests as runner

OK = 'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.02s'
FILTERED = 'test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 7 filtered out; finished in 0.00s'


class RunnerReceipts(unittest.TestCase):
    def invoke(self, runs, selected=None, crate='loomward-engine'):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            prog = (crate, 'unit', 'fake-libtest', root)
            calls = []
            def sub(args, **opts):
                from types import SimpleNamespace
                if args == runner.BUILD:
                    return SimpleNamespace(returncode=0, stdout='')
                calls.append(args[1:])
                code, output = runs[len(calls)-1]
                opts['stdout'].write(output.encode())
                return SimpleNamespace(returncode=code)
            capture = io.StringIO()
            with patch.object(runner, 'TIMES', root/'timing.json'), patch.object(runner, 'programs', return_value=[prog]), patch.object(runner.subprocess, 'run', side_effect=sub), contextlib.redirect_stdout(capture):
                result = runner.main(selected, workers=1)
            return result, calls, capture.getvalue()

    def test_exit_zero_is_not_enough(self):
        for line in (OK.replace('ok.', 'FAILED.'), OK.replace('0 failed', '1 failed'),
                     'test result: ok. 1 passed', OK+'\n'+OK, OK+'\ntest result: fabricated',
                     'test result: fabricated\n'+OK, 'test thing ... FAILED\n'+OK, 'unrelated output'):
            with self.subTest(line=line):
                self.assertEqual(self.invoke([(0, line)])[0], 1)

    def test_good_receipt_and_filtered_program(self):
        self.assertEqual(self.invoke([(0, 'test suite::thing ... ok\r\n'+OK+'\r\n')], {'loomward-engine': ('thing',)})[0], 0)
        self.assertEqual(self.invoke([(0, FILTERED)])[0], 0)
        self.assertEqual(self.invoke([(0, FILTERED)], {'loomward-engine': ('thing',)})[0], 1)
        self.assertEqual(self.invoke([(9, OK)])[0], 1)

    def test_exact_retry_needs_the_same_named_passing_tests(self):
        failed = 'test suite::slow ... FAILED\n\n---- suite::slow stdout ----\ncalled unwrap with code: DeadlineExceeded\n\nfailures:\n\ntest result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.02s\n'
        for retry, expected in [('test suite::slow ... ok\n'+OK, 0), ('test other::slow ... ok\n'+OK, 1),
                                ('test suite::slow ... ok\n'+OK.replace('1 passed','10 passed'), 1),
                                ('test suite::slow ... ok\n'+OK+'\n'+OK, 1),
                                (OK, 1)]:
            with self.subTest(output=retry):
                result, calls, _ = self.invoke([(101, failed), (0, retry)])
                self.assertEqual(calls, [[], ['--exact','suite::slow']])
                self.assertEqual(result, expected)

    def test_loud_failure_keeps_first_and_last_diagnostics(self):
        text = 'first-line\n' + ('x'*4096+'\n')*270 + 'last-line\n'
        result, calls, output = self.invoke([(101, text)])
        self.assertEqual(result, 1); self.assertEqual(len(calls), 1)
        self.assertIn('first-line', output); self.assertIn('last-line', output)

    def test_loud_success_does_not_expose_diagnostics(self):
        huge = 'ignored-diagnostic'*10000
        result, _, output = self.invoke([(0, huge+'\n'+OK)])
        self.assertEqual(result, 0); self.assertNotIn('ignored-diagnostic', output)

    def test_record_boundaries_and_giant_diagnostic_do_not_forge_a_summary(self):
        for offset in range(128):
            with self.subTest(offset=offset), patch.object(runner,'BLOCK',128):
                data=('X'*offset+'\n'+'z'*400+OK+'\n'+'test m::ok ... ok\r\n'+OK).encode()
                info,names=runner.receipt(io.BytesIO(data),('ok',))
                self.assertTrue(info.clean());self.assertEqual(names,{'ok'})

    def test_non_protocol_bytes_can_be_printed_across_utf8_chunk_boundaries(self):
        text='Z'*(runner.BLOCK-1)+'é'+('q'*100)+'\n'
        result, _, out=self.invoke([(91,text)])
        self.assertEqual(result,1);self.assertIn(text,out)

    def test_repository_archived_windows_libtest_summary_syntax(self):
        root=Path(__file__).resolve().parents[1]
        source=root/'evidence/v3/native/native-test-log.txt'
        summaries=[line for line in source.read_bytes().splitlines() if line.startswith(b'test result:')]
        self.assertTrue(summaries)
        for line in summaries:
            with self.subTest(line=line):
                self.assertTrue(runner.receipt(io.BytesIO(line),())[0].clean())

if __name__ == '__main__':
    unittest.main()
