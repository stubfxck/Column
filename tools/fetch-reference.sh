#!/usr/bin/env bash
# Скачивает эталонный ванильный сервер и данные в ./reference (в .gitignore).
# Использование: tools/fetch-reference.sh [версия] [--decompile]
# Нужно: curl, python3, JDK 25 в PATH; для --decompile еще vineflower.jar ($VINEFLOWER).
set -euo pipefail

VERSION="${1:-26.2}"
DECOMPILE="${2:-}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
REF="$ROOT/reference"
mkdir -p "$REF"
cd "$REF"

curl -fsSL https://piston-meta.mojang.com/mc/game/version_manifest_v2.json -o version_manifest_v2.json
python3 - "$VERSION" <<'EOF'
import json, sys, urllib.request
ver = sys.argv[1]
m = json.load(open("version_manifest_v2.json"))
url = next(v["url"] for v in m["versions"] if v["id"] == ver)
urllib.request.urlretrieve(url, f"{ver}.json")
srv = json.load(open(f"{ver}.json"))["downloads"]["server"]
open("server.url", "w").write(srv["url"])
open("server.sha1", "w").write(srv["sha1"])
EOF

curl -fsSL "$(cat server.url)" -o "server-$VERSION.jar"
echo "$(cat server.sha1)  server-$VERSION.jar" | sha1sum -c -

mkdir -p vanilla-data
(cd vanilla-data && java -DbundlerMainClass=net.minecraft.data.Main -jar "../server-$VERSION.jar" --all --output .)

python3 - "$VERSION" <<'EOF'
import sys, zipfile
ver = sys.argv[1]
z = zipfile.ZipFile(f"server-{ver}.jar")
z.extract(f"META-INF/versions/{ver}/server-{ver}.jar", "bundle")
# Шаблоны построек (NBT) и строки перевода лежат только внутри вложенного jar.
import io
inner = zipfile.ZipFile(io.BytesIO(z.read(f"META-INF/versions/{ver}/server-{ver}.jar")))
for n in inner.namelist():
    structure = n.startswith("data/minecraft/structure/") and n.endswith(".nbt")
    if structure or n == "assets/minecraft/lang/en_us.json":
        inner.extract(n, "vanilla-data")
EOF

if [ "$DECOMPILE" = "--decompile" ]; then
  mkdir -p decompiled
  java -Xmx4g -jar "${VINEFLOWER:?задай путь к vineflower.jar}" -thr=4 -log=WARN \
    "bundle/META-INF/versions/$VERSION/server-$VERSION.jar" decompiled/
fi
# Убираем временное, оставляем server-<версия>.jar, vanilla-data/ и decompiled/
rm -rf bundle version_manifest_v2.json "$VERSION.json" server.url server.sha1 \
  vanilla-data/libraries vanilla-data/logs vanilla-data/versions
echo "Готово: $REF"
