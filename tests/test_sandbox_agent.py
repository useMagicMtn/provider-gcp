"""Exercise the bounded execution helper locally without Google resources."""
import json
import pathlib
import sys
import tempfile
import time
import types
import unittest

source = (pathlib.Path(__file__).resolve().parents[1] / "src/sandbox/agent.py").read_text()
agent = types.ModuleType("sandbox_agent")
exec(compile(source.split("\n\ntry:\n    request =")[0], "sandbox_agent", "exec"), agent.__dict__)


class AgentTests(unittest.TestCase):
    def run_command(self, code, args=(), timeout=1000, limit=4096):
        with tempfile.TemporaryDirectory() as directory:
            return agent.execute({"command": sys.executable, "args": ["-c", code, *args],
                                  "timeout_ms": timeout, "max_output_bytes": limit}, cwd=directory)

    def test_literal_arguments_and_exit_status(self):
        literal = "x; $(touch /tmp/not-a-command)"
        result = self.run_command("import json,sys;print(json.dumps(sys.argv[1:]));sys.stderr.write('error');sys.exit(7)", [literal])
        self.assertEqual(json.loads(result["stdout"]), [literal])
        self.assertEqual(result["stderr"], "error")
        self.assertEqual(result["exit_code"], 7)
        self.assertFalse(result["timed_out"])

    def test_timeout_kills_command(self):
        result = self.run_command("import time;time.sleep(20)", timeout=100)
        self.assertTrue(result["timed_out"])
        self.assertNotEqual(result["exit_code"], 0)
        self.assertLess(result["elapsed_ms"], 1500)

    def test_combined_output_is_bounded_and_utf8_remains_valid(self):
        result = self.run_command("import sys;sys.stdout.write('☃'*10000);sys.stderr.write('x'*10000)", limit=101)
        self.assertTrue(result["truncated"])
        self.assertLessEqual(len(result["stdout"].encode()) + len(result["stderr"].encode()), 101)

    def test_background_children_do_not_outlive_the_command(self):
        with tempfile.TemporaryDirectory() as directory:
            marker = pathlib.Path(directory) / "leaked"
            child = f"import time,pathlib;time.sleep(.4);pathlib.Path({str(marker)!r}).touch()"
            parent = f"import subprocess,sys;subprocess.Popen([sys.executable,'-c',{child!r}]);print('done')"
            result = self.run_command(parent)
            self.assertEqual(result["stdout"].strip(), "done")
            time.sleep(.5)
            self.assertFalse(marker.exists())

    def test_invalid_requests_cannot_execute(self):
        for change in ({"timeout_ms": 30001}, {"max_output_bytes": 16385}, {"args": ["x"*2049]}, {"command": "a\0b"}):
            with self.subTest(change=change):
                request = {"command": "echo", "args": [], "timeout_ms": 1000, "max_output_bytes": 100}
                request.update(change)
                with self.assertRaises(ValueError):
                    agent.validate(request)


class IdleTests(unittest.TestCase):
    def test_idle_process_handles_pod_termination(self):
        import subprocess
        idle = pathlib.Path(__file__).resolve().parents[1] / "src/sandbox/idle.py"
        process = subprocess.Popen([sys.executable, str(idle)])
        try:
            time.sleep(.1)
            process.terminate()
            self.assertEqual(process.wait(timeout=1), 0)
        finally:
            if process.poll() is None:
                process.kill()
            process.wait()


if __name__ == "__main__":
    unittest.main()
