#!/bin/sh
# Writes the Scoop manifest of a release from the template
# packaging/scoop/oryx.json: the version and the checksum of the
# portable zip. The manifest is the file of the pull request on
# ScoopInstaller/Extras, bucket/oryx.json there. Once it is merged, the
# bucket's own task reads each new release and writes its version and
# its checksum.
#
# Usage: scoop.sh <version> <portable zip> <manifest to write> [schema]
#
# The manifest names the zip, its top folder oryx, oryx.exe and the data
# folder: a zip that is not so is refused, and nothing is written. The
# written file is read back as JSON, and checked against Scoop's schema
# when its file is given (channels.sh downloads it). Needs sha256sum and
# python3; the schema check also needs python's jsonschema.
set -e
here="$(cd "$(dirname "$0")" && pwd)"
VERSION=$1
zip=$2
out=$3
schema=$4
if [ -z "$VERSION" ] || [ -z "$zip" ] || [ -z "$out" ]; then
    echo "usage: scoop.sh <version> <portable zip> <manifest to write> [schema]" >&2
    exit 1
fi
refuse() {
    echo "scoop.sh: $1" >&2
    exit 1
}
name="oryx-$VERSION-windows-x86_64-portable.zip"
[ -f "$zip" ] || refuse "$zip is missing"
[ "$(basename "$zip")" = "$name" ] || refuse "the zip is not named $name, the name Scoop's update reads"
python3 - "$zip" <<'PY' || refuse "the zip is not the portable copy the manifest names"
import sys, zipfile
names = zipfile.ZipFile(sys.argv[1]).namelist()
missing = [n for n in ("oryx/oryx.exe", "oryx/data/") if n not in names]
outside = [n for n in names if not n.startswith("oryx/")]
for n in missing:
    print(f"scoop.sh: {n} is not in the zip", file=sys.stderr)
for n in outside[:3]:
    print(f"scoop.sh: {n} is outside the folder oryx", file=sys.stderr)
sys.exit(1 if missing or outside else 0)
PY
sha=$(sha256sum "$zip" | cut -d' ' -f1)
mkdir -p "$(dirname "$out")"
sed -e "s|@VERSION@|$VERSION|g" -e "s|@SHA256@|$sha|g" "$here/scoop/oryx.json" > "$out"
python3 - "$out" "$VERSION" "$sha" "$schema" <<'PY'
import json, sys
out, version, sha, schema = sys.argv[1:5]
manifest = json.load(open(out))
assert manifest["version"] == version, manifest["version"]
assert manifest["architecture"]["64bit"]["hash"] == sha
if schema:
    import jsonschema
    jsonschema.validate(manifest, json.load(open(schema)))
    print("oryx.json: valid against Scoop's schema")
PY
echo "scoop.sh: $out written for $VERSION"
echo "  portable zip $sha"
