# A managed guest places project shims before Debian's Python in PATH.
# Check dependencies in the same isolated interpreter that receives the ticket.
live_python=
for candidate in /usr/bin/python3 python3; do
    if "$candidate" -I -c '
import sys
if sys.version_info < (3, 11):
    sys.exit(1)
import aiohttp, yarl
if sys.argv[1] == "browser":
    import playwright.async_api
' "$live_runtime" >/dev/null 2>&1; then
        live_python=$candidate
        break
    fi
done
if [ -z "${live_python:-}" ]; then
    echo "Live requires Python 3.11+, aiohttp and, for node browsers, Playwright." >&2
    exit 1
fi
