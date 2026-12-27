"""Independent conservative pattern check. Report locations only."""
import re
from pathlib import Path
import sys, tarfile, zipfile

patterns=[
    rb"(?:gh[pousr]_|github_pat_)[A-Za-z0-9_]{28,}",
    rb"AKIA[A-Z0-9]{16}",
    rb"-----BEGIN (?:RSA |EC |OPENSSH |DSA )?PRIVATE KEY-----",
    rb"(?:sk_live_|xox[baprs]-)[A-Za-z0-9_-]{15,}",
    rb"(?i)(?:authorization:\s*bearer\s+|(?:password|api_key|client_secret)\s*=\s*['\"])[a-z0-9_.-]{16,}"
]
rules=[re.compile(x) for x in patterns]
count=0
def inspect(label,raw):
    global count
    count+=1
    if any(r.search(raw) for r in rules):
        raise SystemExit("Manual review required in "+label)

for arg in sys.argv[1:]:
    p=Path(arg)
    for path in ([p] if p.is_file() else p.rglob("*")):
        if not path.is_file() or path.is_symlink() or "__pycache__" in path.parts:
            continue
        if path.name.endswith((".tar.gz",".crate")):
            with tarfile.open(path) as tar:
                for m in tar:
                    if m.isfile():inspect(m.name,tar.extractfile(m).read())
        elif path.suffix==".zip":
            with zipfile.ZipFile(path) as z:
                for name in z.namelist():inspect(name,z.read(name))
        else:inspect(str(path),path.read_bytes())
if not count: raise SystemExit("Nothing to inspect")
print(count,"files or archive members checked. No matching patterns.")
