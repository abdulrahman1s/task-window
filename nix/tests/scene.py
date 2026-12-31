"""Stands in for well-known programs, by the name it is started with."""

import os
import subprocess
import sys
import time

# Name: MiB of memory, share of a CPU thread, and what it starts, with how many.
PROGRAMS = {
    "claude": (180, 0.01, "cargo", 1),
    "cargo": (40, 0.02, "rustc", 5),
    "rustc": (90, 1.0, None, 0),
    "firefox": (260, 0.05, None, 0),
    "blender": (520, 0.12, None, 0),
    "ghostty": (150, 0.01, None, 0),
    "backup": (30, 0.35, None, 0),
}

name = sys.argv[1]
size, share, child, count = PROGRAMS[name]
if name == "firefox" and len(sys.argv) == 2:
    child, count = "firefox", 6
memory = bytearray((60 if len(sys.argv) > 2 else size) << 20)
memory[::4096] = b"x" * len(memory[::4096])
for _ in range(count):
    subprocess.Popen([f"/tmp/bin/{child}", __file__, child] + ["helper"] * (child == name))
while True:
    end = time.monotonic() + 0.1 * share
    while time.monotonic() < end:
        pass
    time.sleep(0.1 * (1 - share))
