import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import bench


class BenchStatsTests(unittest.TestCase):
    def test_binomial_trim_exact_values(self):
        with self.assertRaises(ValueError):
            bench.binomial_trim(5)
        for n in (6, 7, 8):
            self.assertEqual(bench.binomial_trim(n), 0, f"n={n}")
        for n in (9, 10, 11):
            self.assertEqual(bench.binomial_trim(n), 1, f"n={n}")
        for n in (12, 13, 14):
            self.assertEqual(bench.binomial_trim(n), 2, f"n={n}")

    def test_compare_under_6_rounds_is_unclear(self):
        res = bench.compare_rounds([100] * 5, [50] * 5)
        self.assertEqual(res["verdict"], "UNCLEAR")
        self.assertFalse(res["all_rounds_pass"])

    def test_owner_8_round_all_rounds_15pct_rule(self):
        old = [100.0] * 8
        # 7 rounds at 20% gain, 1 round at 14.9% gain -> MUST fail all_rounds_pass
        nearly = [80.0] * 7 + [85.1]
        res_fail = bench.compare_rounds(old, nearly, min_gain_pct=15.0)
        self.assertFalse(res_fail["all_rounds_pass"])
        self.assertNotEqual(res_fail["verdict"], "AHEAD")

        # All 8 rounds >= 15.0% -> PASS & AHEAD
        good = [80.0] * 7 + [85.0]
        res_ok = bench.compare_rounds(old, good, min_gain_pct=15.0)
        self.assertTrue(res_ok["all_rounds_pass"])
        self.assertEqual(res_ok["verdict"], "AHEAD")
        self.assertEqual(res_ok["trim"], 0)
        self.assertEqual(res_ok["ci_low_pct"], 15.0)

    def test_compare_behind(self):
        res = bench.compare_rounds([100.0] * 8, [125.0] * 8, min_gain_pct=15.0)
        self.assertEqual(res["verdict"], "BEHIND")
        self.assertFalse(res["all_rounds_pass"])

    def test_budget_check_pass_and_fail(self):
        budgets = {
            "limits": {
                "start_to_window_ms": {"stop_max": 300},
                "memory_30s_mb": {"stop_max": 80},
                "download_bytes": {"stop_max": 14_000_000},
            }
        }
        good = {
            "download_bytes": 9_000_000,
            "summary": {"medians": {"start_to_window_ms": 260, "memory_30s_mb": 70}},
        }
        self.assertEqual(bench.check_budgets(good, budgets), [])

        bad = {
            "download_bytes": 14_500_000,
            "summary": {"medians": {"start_to_window_ms": 310, "memory_30s_mb": 70}},
        }
        problems = bench.check_budgets(bad, budgets)
        self.assertEqual(len(problems), 2)
        self.assertTrue(any("download_bytes" in p for p in problems))
        self.assertTrue(any("start_to_window_ms" in p for p in problems))

    def test_quiet_guard_refuses_active_build_process(self):
        busy = bench.find_busy_build_processes([
            "/usr/bin/login",
            "/Users/x/.cargo/bin/rustc --edition=2024 src/lib.rs",
            "python3 benchmarks/test_bench.py",
        ])
        self.assertEqual(len(busy), 1)
        self.assertIn("rustc", busy[0])

    def test_power_check_rule(self):
        self.assertTrue(bench.check_mac_power("Now drawing from 'AC Power'")[0])
        self.assertTrue(bench.check_mac_power("Now drawing from 'Battery Power'\n -InternalBattery-0 50%")[0])
        self.assertFalse(bench.check_mac_power("Now drawing from 'Battery Power'\n -InternalBattery-0 49%")[0])
        self.assertFalse(bench.check_mac_power("unknown")[0])


if __name__ == "__main__":
    unittest.main()
