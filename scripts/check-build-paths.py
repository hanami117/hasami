"""Check an unpacked release for references to the current builder's home directory."""

import os
from pathlib import Path
import sys


def contains_home(path, marker):
    if path.is_symlink():
        return marker in os.fsencode(os.readlink(path))
    if not path.is_file():
        return False
    tail = b""
    with path.open("rb") as stream:
        while chunk := stream.read(1024 * 1024):
            data = tail + chunk
            if marker in data:
                return True
            tail = data[-(len(marker) - 1):]
    return False


def main():
    if len(sys.argv) != 2 or not (root := Path(sys.argv[1])).is_dir():
        sys.exit("Usage: python3 -I scripts/check-build-paths.py UNPACKED_DIRECTORY")
    home = Path.home()
    if not home.is_absolute() or home == home.parent:
        sys.exit("Cannot identify the builder's home directory")
    marker = os.fsencode(home) + b"/"
    count = 0
    for folder, dirs, files in os.walk(root, onerror=raise_error):
        for name in dirs + files:
            path = Path(folder, name)
            if contains_home(path, marker):
                count += 1
    if count:
        sys.exit(f"Found the builder's home path in {count} package entries. Rebuild with neutral paths.")
    print("No references to the builder's home path found.")


def raise_error(error):
    raise error


if __name__ == "__main__":
    try:
        main()
    except OSError:
        sys.exit("Could not read the entire package.")
