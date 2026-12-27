"""Exercise the CLI against a loopback-only GitHub fixture."""
import csv, hashlib, json, os, subprocess, sys, tempfile
from pathlib import Path

exe = Path(sys.argv[1]).resolve()
from fixture import GH_SCRIPT, start

temp = tempfile.TemporaryDirectory()
home = Path(temp.name)
env = dict(HOME=str(home), GH_TOKEN="dummy-env-value", TERM="xterm-256color", NO_COLOR="1",
           REPORAPI_FIXTURE_PORT=str(start(home)))
if os.name == "nt":
    env.update(LOCALAPPDATA=str(home), SystemRoot=os.environ["SystemRoot"], PATH=str(home))
    data_root = home / "reporapi"
else:
    data_root = home / ("Library/Application Support" if sys.platform == "darwin" else ".config") / "reporapi"
    helper = home / "gh"
    helper.write_text("#!" + sys.executable + "\n" + GH_SCRIPT)
    helper.chmod(0o700)
    env["PATH"] = f"{home}:/usr/bin:/bin"

def require_fixture(binary):
    assert b"x-reporapi-fixture-case" in Path(binary).read_bytes(), (
        "Build a debug fixture binary with RUSTFLAGS='--cfg reporapi_fixture' before online tests."
    )

calls=0
def invoke(*args,mode="",code=0,other=None):
    global calls
    calls+=1
    p=subprocess.run([exe,*args],env={**env,"CASE":mode,**(other or {})},cwd=home,
                     stdin=subprocess.DEVNULL,stdout=subprocess.PIPE,stderr=subprocess.PIPE,timeout=20)
    assert b"dummy-" not in p.stdout+p.stderr
    assert b"Z"*18 not in p.stdout+p.stderr
    assert b"\x1b" not in p.stdout+p.stderr
    assert p.returncode==code,(args,p.returncode,p.stderr[:300])
    return p.stdout.decode()
def writes():
    return [s for s in (home/"log").read_text().splitlines() if not s.startswith("GET")]
def alter(path,fn,code=1):
    v=json.loads((home/path).read_text())
    fn(v["plan"])
    v["digest"]=hashlib.sha256(json.dumps(v["plan"],sort_keys=True,separators=(",",":"),ensure_ascii=False).encode()).hexdigest()
    (home/"bad").write_text(json.dumps(v))
    invoke("apply","bad","--yes",code=code)

def cache_privacy():
    cache = data_root / "cache"
    files = list(cache.glob("v2-*.json"))
    assert files
    for file in files:
        raw = file.read_text()
        assert "permissions" not in raw
        assert "dummy-" not in raw
        snapshot = json.loads(raw)
        assert snapshot["schema"] == 2
        assert all(item["visibility"] == "public" for item in snapshot["items"])

def test():
    require_fixture(exe)
    assert "Usage" in invoke()
    assert "1.0.0" in invoke("--version")
    for cmd in "auth doctor completions list summary inspect compare topics metadata readme audit scan traffic activity export plan apply history cache".split():
        assert "Usage" in invoke(cmd,"--help")
    if os.name != "nt":
        invoke("auth","login")
    assert "GH_TOKEN" in invoke("auth","status")
    assert "Public API" not in invoke("doctor","--offline")
    for shell in ("bash", "zsh", "fish", "powershell"):
        assert "reporapi" in invoke("completions",shell)
    if os.name != "nt":
        assert "gh" in invoke("auth","status",other=dict(GH_TOKEN=""))
        invoke("auth","status",other=dict(GH_TOKEN="",MISSING="1"),code=1)
    invoke("auth","status",mode="expired",code=1)
    legacy = data_root / "cache/42-demo-false-false.json"
    legacy.parent.mkdir(parents=True)
    legacy.write_text(json.dumps({"schema": 1, "items": [{"permissions": {"admin": True}}]}))
    leftover = legacy.with_name(".reporapi-1-1-1")
    leftover.write_bytes(legacy.read_bytes())
    unrelated = legacy.with_name("unrelated.json")
    unrelated.write_text("{}")
    invoke("list",mode="bad304",code=1)
    assert not legacy.exists() and not leftover.exists() and unrelated.exists()
    assert "partial" in invoke("list","--format","json",mode="failpage",code=3)
    assert len(json.loads(invoke("list","--format","json"))["items"])==2
    assert "beta" in invoke("list",mode="cached")
    assert "total stars" in invoke("summary","--format","json")
    assert "alpha" in invoke("list","--language","Rust","--min-stars","1")
    assert "alpha" not in invoke("list","--min-stars","10000")
    assert len(json.loads(invoke("list","--include-forks","--include-archived","--format","json"))["items"])==4
    assert "omega" in invoke("list","--visibility","private")
    assert "omega" not in invoke("list","--offline","--account","demo")
    invoke("list","--offline","--account","stranger",code=1)
    invoke("list","--offline","--account","demo","--owner","demo",code=1)
    invoke("list","--owner","demo")
    assert "alpha" in invoke("list","--offline","--account","demo","--owner","demo")
    invoke("cache","status")
    cache_privacy()
    repo="demo/alpha"
    assert "alpha" in invoke("inspect","alpha","--owner","demo")
    invoke("inspect",repo,mode="archived",code=1)
    assert "views_count" in invoke("compare",repo,"demo/beta")
    assert "14-day" in invoke("traffic",repo,"--per","week")
    invoke("traffic",repo,mode="deny",code=3)
    assert "commit" in invoke("activity",repo)
    assert "old body" in invoke("readme","show",repo)
    invoke("audit","--all","--format","json")
    invoke("audit","--repo",repo,"--fail-on","info",mode="deny",code=3)
    invoke("audit","--repo",repo,"--fail-on","warning",mode="create",code=4)
    invoke("scan","--repo",repo,"--fail-on","warning",code=4)
    assert "partial" in invoke("scan","--all",mode="truncated",code=3)
    invoke("scan","--repo",repo,"--all",code=2)
    for k in ["scan","audit","repos","traffic"]:
        invoke("export",k,"--all","--format","csv","--output",k)
        with (home/k).open() as f:
            rows=list(csv.reader(f))
            assert len(rows)>1 and all(len(row)==len(rows[0]) for row in rows)
        if os.name != "nt":
            assert (home/k).stat().st_mode&0o077==0
    invoke("export","repos","--all","--output","repos",code=1)
    invoke("topics","add","tools","--repo",repo,"--dry-run")
    invoke("topics","add","Rust","--repo",repo,"--save-plan","topics.json")
    assert "Digest verified" in invoke("plan","show","topics.json")
    assert "Local validation" in invoke("plan","check","topics.json")
    assert "Online validation completed" in invoke("plan","check","topics.json","--online")
    invoke("apply","topics.json",code=5)
    invoke("apply","topics.json","--yes",mode="other",code=1)
    alter("topics.json",lambda d:d["actions"][0].update(operation="DELETE"))
    alter("topics.json",lambda d:d["actions"][0].update(repo="demo/../other"))
    alter("topics.json",lambda d:d["actions"].append(d["actions"][0]))
    invoke("metadata","set","--description","abc","--repo",repo,"--save-plan","check.json")
    invoke("apply","check.json","--yes",mode="renumber",code=3)
    invoke("metadata","set","--description","abc","--repo",repo,mode="sensitive",code=2)
    alter("topics.json",lambda d:d.update(created=1,expires=86401),code=3)
    alter("topics.json",lambda d:d.update(schema=99),code=3)
    alter("topics.json",lambda d:d.update(unexpected=True))
    invalid=json.loads((home/"topics.json").read_text())
    invalid["digest"]="0"*64
    (home/"modified.json").write_text(json.dumps(invalid))
    invoke("apply","modified.json","--yes",code=3)
    invoke("metadata","set","--description","unchanged","--repo",repo,"--save-plan","stale.json")
    invoke("apply","stale.json","--yes",mode="stale",code=3)
    invoke("metadata","set","--description","admin","--repo",repo,"--save-plan","denied.json")
    invoke("apply","denied.json","--yes",mode="noadmin",code=3)
    assert not writes()
    invoke("apply","topics.json","--yes")
    assert len(writes())==1
    invoke("apply","topics.json","--yes",code=1)
    run_id=json.loads((home/"topics.json").read_text())["digest"]
    invoke("history","list")
    assert "applied" in invoke("history","show",run_id)
    invoke("history","revert",run_id,"--save-plan","undo.json")
    invoke("apply","undo.json","--yes")
    invoke("history","revert",run_id,code=3)
    invoke("metadata","set","--description","test","--all","--save-plan","bulk.json")
    invoke("apply","bulk.json","--yes",mode="partial",code=3)
    t=[float(x.split()[-1]) for x in writes()[-2:]]
    assert t[1]-t[0]>.90
    invoke("metadata","set","--description","different","--repo",repo,"--save-plan","lost.json")
    n=len(writes())
    assert "uncertain" in invoke("apply","lost.json","--yes",mode="lost",code=3)
    assert len(writes())==n+1
    lost_id = json.loads((home/"lost.json").read_text())["digest"]
    run = data_root / "history/42" / (lost_id + ".json")
    interrupted = json.loads(run.read_text())
    interrupted["results"][0]["status"] = "pending"
    run.write_text(json.dumps(interrupted))
    legacy_root = data_root.with_name("biasedfilms-repoctl")
    legacy_root.mkdir()
    invoke("history", "status", code=2)
    legacy_root.rmdir()
    if os.name != "nt":
        legacy_root.symlink_to(data_root, target_is_directory=True)
        invoke("history", "status", code=1)
        legacy_root.unlink()
    data_root.rename(legacy_root)
    corrupt_id = "a" * 64
    corrupt = legacy_root / "history/42" / (corrupt_id + ".json")
    corrupt.write_text("incomplete journal")
    wrong_account = legacy_root / "history/43" / (run_id + ".json")
    wrong_account.parent.mkdir()
    wrong_account.write_bytes((legacy_root / "history/42" / (run_id + ".json")).read_bytes())
    assert "applied" in invoke("history", "show", run_id)
    assert not legacy_root.exists() and not (data_root / "cache").exists()
    assert (data_root.with_name("biasedfilms-repoctl-cache-backup") / unrelated.name).is_file()
    invoke("history", "show", run_id, mode="other", code=1)
    invoke("history", "show", corrupt_id, code=1)
    migrated_corrupt = data_root / corrupt.relative_to(legacy_root)
    assert migrated_corrupt.read_text() == "incomplete journal"
    migrated_corrupt.unlink()
    invoke("apply", "topics.json", "--yes", code=1)
    assert "reconciliation" in invoke("history","show",lost_id,"--format","json",code=3)
    assert json.loads(run.read_text())["results"][0]["status"] == "uncertain"
    assert len(writes()) == n + 1
    assert "unresolved_runs" in invoke("history","status","--format","json")
    invoke("history","clear",code=5)
    assert "retained_unresolved_runs" in invoke("history","clear","--yes","--format","json",code=3)
    cmd=("readme","update",repo,"--file","input.md","--message","Edit")
    src=home/"input.md"
    src.write_text("new body\n")
    assert "+new body" in invoke(*cmd,"--save-plan","doc.json")
    assert "new body" not in (home/"doc.json").read_text()
    invoke("apply","doc.json","--yes",code=2)
    assert "README source requires" in invoke("plan","show","doc.json")
    src.write_text("different\n")
    invoke("apply","doc.json","--source","input.md","--yes",code=3)
    src.write_text("new body\n")
    invoke("apply","doc.json","--source","input.md","--yes",mode="old",code=3)
    invoke("apply","doc.json","--source","input.md","--yes")
    invoke(*cmd,"--create","--path","README.md","--save-plan","create.json",mode="create")
    invoke("apply","create.json","--source","input.md","--yes",mode="create")
    invoke("list","--sort","stars","--search","beta")
    invoke("inspect",repo,"--offline","--account","demo")
    invoke("metadata","set","--clear-homepage","--repo",repo)
    invoke("topics","remove","tools","--repo",repo)
    invoke("topics","replace","alpha","--repo",repo)
    invoke("audit",code=2)
    invoke("apply","doc.json","--offline","--account","demo","--yes",code=1)
    invoke("cache","clear")
    assert (data_root / "history").is_dir()
    invoke("list","--offline","--account","demo",code=1)
    print(calls,"CLI checks passed with synthetic GitHub responses")

if __name__=="__main__":
    test()
