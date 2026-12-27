"""Build and verify a source archive from the public Git file set."""
import argparse
import hashlib
from pathlib import Path
import subprocess
import tomllib
import zipfile

parser = argparse.ArgumentParser()
parser.add_argument("--tracked", action="store_true", help="Use the checked-out Git index only")
args = parser.parse_args()
command = ["git", "ls-files", "-z", "--cached"]
if not args.tracked:
    command += ["--others", "--exclude-standard"]
paths = sorted({name.decode("utf-8") for name in subprocess.check_output(command).split(b"\0") if name})
top = {".gitignore", "Cargo.toml", "Cargo.lock", "README.md", "LICENSE", "deny.toml"}
directories = {".github/workflows": {".yml"}, "src": {".rs"}, "tests": {".py", ".rs"},
               "packaging": {".py"}}
contents = {}
for name in paths:
    path = Path(name)
    if (name not in top and path.suffix not in directories.get(str(path.parent), set())
            or not path.is_file() or path.is_symlink()):
        raise SystemExit(f"Review public archive input {name}")
    contents[name] = path.read_bytes()
if not top <= contents.keys():
    raise SystemExit("Source archive is missing project metadata")
version = tomllib.loads(contents["Cargo.toml"].decode())["package"]["version"]
dist = Path("dist")
dist.mkdir(exist_ok=True)
archive = dist / f"reporapi-v{version}-source.zip"
with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED) as output:
    for name, data in contents.items():
        entry = zipfile.ZipInfo(name, (1980, 1, 1, 0, 0, 0))
        entry.create_system = 3
        entry.external_attr = 0o100644 << 16
        output.writestr(entry, data, zipfile.ZIP_DEFLATED)
with zipfile.ZipFile(archive) as check:
    assert check.namelist() == paths
    assert all(check.read(name) == data for name, data in contents.items())
line = f"{hashlib.sha256(archive.read_bytes()).hexdigest()}  {archive.name}"
sums = dist / "SHA256SUMS"
prior = sums.read_text().splitlines() if sums.exists() else []
sums.write_text("\n".join([entry for entry in prior if entry.split()[-1] != archive.name] + [line]) + "\n")
print(f"{len(paths)} verified public files")
print(line)
