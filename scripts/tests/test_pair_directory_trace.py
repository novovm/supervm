import importlib.util
import json
import unittest
from pathlib import Path

spec = importlib.util.spec_from_file_location(
    "pair", Path(__file__).resolve().parents[1] / "pair-directory-trace.py")
pair = importlib.util.module_from_spec(spec)
spec.loader.exec_module(pair)

TAG = "0123456789abcdef"
START = [f"ASAS directory-tag 2 session={TAG} path=relay", "ASAS directory 2 uca-offer-written 22"]
END = "ASAS directory 2 uca-timeout 8022"
ROW = ("directory inbound failed last=finished_written elapsed_ms=7400 verified_ms=None "
       f"path=unknown session={TAG} response_ms=Some(8)")


class TestPair(unittest.TestCase):
    def test_server_write_does_not_mean_receipt(self):
        record = pair.correlate(START + [END], "2", [json.dumps({"MESSAGE": ROW})])
        self.assertNotIn(TAG, json.dumps(record))
        self.assertEqual(record["attempts"][0]["response"], "server_wrote_client_timed_out")

    def test_no_server_write_and_no_client_timeout(self):
        row = ROW.replace("Some(8)", "None").replace("finished_written", "offer_verified")
        self.assertEqual(pair.correlate(START + [END], "2", [row])["attempts"][0]["response"],
                         "server_write_unconfirmed_client_timed_out")
        self.assertEqual(pair.correlate(START, "2", [row])["attempts"][0]["response"],
                         "incomplete_observation")

    def test_reopen_is_distinct(self):
        other = "a" * 16
        steps = START + [END, "ASAS directory 2 uca-reopen-silent-offer 8023",
                         "ASAS directory 1 uca-response-verified 8024",
                         f"ASAS directory-tag 2 session={other} path=relay",
                         "ASAS directory 2 uca-offer-written 8532",
                         "ASAS directory 2 uca-response-verified 9090",
                         "ASAS directory 2 uca-signed 10393"]
        rows = pair.correlate(steps, "2", [ROW.replace(TAG, other), ROW])["attempts"]
        self.assertEqual(len(rows), 2)
        self.assertEqual(rows[0]["response"], "server_wrote_client_timed_out")
        self.assertEqual(rows[1]["response"], "client_verified")
        self.assertNotIn("signed", rows[0])

    def test_old_server_or_unrelated_session_is_not_a_match(self):
        rows = ["directory inbound failed last=finished_written elapsed_ms=7148",
                ROW.replace(TAG, "b"*16)]
        result = pair.correlate(START + [END], "2", rows)
        self.assertEqual(result["attempts"][0]["pair"], "unmatched")
        self.assertEqual(result["inbound_without_usable_tag"], 1)
        self.assertFalse(pair.correlate(START, "1", [ROW])["attempts"])

    def test_duplicate_tag_is_never_joined(self):
        for steps, journal in [(START, [ROW, ROW]), (START * 2, [ROW])]:
            for read in pair.correlate(steps, "2", journal)["attempts"]:
                self.assertEqual(read["pair"], "ambiguous")


if __name__ == "__main__":
    unittest.main()
