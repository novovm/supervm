"""Verify public telemetry extraction against real MP-SPDZ output."""
from pathlib import Path
from h3_seats import phase_metrics


def test_phases():
    lines = Path(__file__).with_name("h3_batch_verbose.txt").read_bytes().splitlines()
    phases = [line for line in lines if line.startswith(b"Spent ")]
    assert len(phases) == 6
    for phase in phases:
        online, offline = phase_metrics(b"discard this line\n" + phase)
        assert online.startswith("phase=online ") and " rounds=115 " in online
        assert offline.startswith("phase=preprocessing ") and " communication_s=" in offline
        for bad in (phase + b" extra", phase[:-1], phase + b"\n" + phase, b""):
            assert phase_metrics(bad) == ["phase_metrics=unavailable"]


if __name__ == "__main__":
    test_phases()
    print("H3 phase extraction passed")
