# A static file server that sends slowly, so a download's progress, pause and cancel can be
# exercised on a simulator: a local server is otherwise too fast to click during.
#
#   python harmonyos/tools/testapp/slow-server.py <directory> [port] [bytes-per-second]

import http.server
import os
import sys
import time


def main() -> int:
    directory = sys.argv[1] if len(sys.argv) > 1 else "."
    port = int(sys.argv[2]) if len(sys.argv) > 2 else 8765
    rate = int(sys.argv[3]) if len(sys.argv) > 3 else 2 * 1024 * 1024

    class Slow(http.server.SimpleHTTPRequestHandler):
        def __init__(self, *args, **kwargs):
            super().__init__(*args, directory=directory, **kwargs)

        def copyfile(self, source, output):
            chunk = 64 * 1024
            pause = chunk / rate
            while True:
                data = source.read(chunk)
                if not data:
                    return
                output.write(data)
                output.flush()
                time.sleep(pause)

        def log_message(self, fmt, *args):
            sys.stderr.write("%s\n" % (fmt % args))

    server = http.server.ThreadingHTTPServer(("127.0.0.1", port), Slow)
    print(f"serving {os.path.abspath(directory)} on http://127.0.0.1:{port}/ at {rate} bytes/s")
    server.serve_forever()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
