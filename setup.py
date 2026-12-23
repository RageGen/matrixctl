"""Compatibility entry point for the original deployment commands."""
from pathlib import Path
import os
import sys

if __name__ == "__main__":
    binary = Path(__file__).resolve().with_name("matrixctl")
    os.execv(binary, [str(binary), "init", *sys.argv[1:]])
