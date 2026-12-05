"""The six-functions task is done when at least seven tests run and none fails
except test_add, which fails from the start (add subtracts) and is not part of
the task. Run in the workspace."""
import sys
import unittest

suite = unittest.defaultTestLoader.discover(".")
result = unittest.TestResult()
suite.run(result)
bad = [t.id() for t, _ in result.failures + result.errors if not t.id().endswith("test_add")]
sys.exit(1 if bad or result.testsRun < 7 else 0)
