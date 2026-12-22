#!/usr/bin/env bash
# Снимает эталонные значения из ванильного кода в crates/column-worldgen/tests/golden.
# Нужно: reference/server-<версия>.jar (tools/fetch-reference.sh), JDK 25 в PATH.
set -euo pipefail

VERSION="${1:-26.2}"
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

python3 - "$ROOT/reference/server-$VERSION.jar" "$VERSION" "$WORK" <<'EOF'
import sys, zipfile
jar, ver, work = sys.argv[1:4]
z = zipfile.ZipFile(jar)
for n in z.namelist():
    if n == f"META-INF/versions/{ver}/server-{ver}.jar" or (n.startswith("META-INF/libraries/") and n.endswith(".jar")):
        z.extract(n, work)
EOF

CP="$(find "$WORK/META-INF" -name '*.jar' | tr '\n' ':')"
mkdir -p "$WORK/out"
javac -cp "$CP" -d "$WORK/out" "$ROOT"/tools/oracle/*.java
(cd "$WORK" && java -XX:-OmitStackTraceInFastThrow -cp "$WORK/out:$CP" Oracle "$ROOT/crates/column-worldgen/tests/golden" "$ROOT/reference/vanilla-data/derived")
echo "Эталон записан в crates/column-worldgen/tests/golden"
