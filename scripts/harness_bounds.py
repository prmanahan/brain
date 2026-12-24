"""harness_bounds — the one wall-clock bound the Python test harnesses and
check scripts under scripts/ share for a subprocess that is NOT itself the
behaviour under test.

It is a hang tripwire, not a latency assertion: a genuinely hung child must
still turn the gate red rather than hang it forever. It is set far above
anything scheduling delay on a loaded machine can produce, because a bound
that load can cross makes the gate red for a reason that is not a verdict on
the change under test. A hit is reported as a hang, never retried.

A bound that IS the behaviour under test does not use this constant.
"""

HARNESS_WALL_CLOCK_SECONDS = 120
