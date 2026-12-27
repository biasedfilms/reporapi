"""Apple Silicon PTY benchmark with explicit public offline fixtures."""
import json, math, os, resource, statistics, subprocess, sys, time
from terminal import session
from acceptance import env, data_root, exe, require_fixture

def p95(samples):
    return round(sorted(samples)[math.ceil(.95*len(samples))-1]*1000,2)
def process(args):
    start=time.monotonic()
    subprocess.run([exe,*args],env=env,stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,check=True)
    return time.monotonic()-start

offline=("--offline","--account","Demo")
cache=data_root / "cache"
cache.mkdir(parents=True)
def populate(n):
    items=[dict(repo=f"Demo/project-{i:05}",id=i+1,owner_id=42,archived=False,fork=False,visibility="public",
                topics=["tools","cli"],description="A small terminal application.",default_branch="main",language="Rust",
                stars=i,license="MIT",forks=3,pushed_at="2026-12-15T10:30:00Z",homepage=None,
                open_issues_including_prs=0) for i in range(n)]
    (cache/"v2-owned-42-demo-false-false.json").write_text(json.dumps(dict(schema=2,time=int(time.time()),items=items,pages=[],
        scope=dict(account=dict(login="Demo",id=42),owner="Demo",visibility="public",archived=False,forks=False))))
def first():
    start=time.monotonic()
    p,key,read,finish,_=session(120,35,args=offline)
    read(b"project-00000",6)
    elapsed=time.monotonic()-start
    key(b"q");finish()
    return elapsed
def idle(n):
    populate(n)
    p,key,read,finish,_=session(120,35,args=offline)
    read(b"project-00000",8)
    read(seconds=.4)
    if n==1000:
        time.sleep(30)
    key(b"q")
    stats=finish()
    if n==1000:
        print("CPU incl. startup and exit %",round(100*(stats.ru_utime+stats.ru_stime)/30,3))
    print(n,"peak RSS MiB",round(stats.ru_maxrss/1048576,2))

populate(1000)
print("First help ms",round(process(["--help"])*1000,2))
print("Help p95 ms",p95([process(["--help"]) for _ in range(30)]))
print("Offline list 1000 p95 ms",p95([process(["list",*offline]) for _ in range(20)]))
print("TUI 1000 first row p95 ms",p95([first() for _ in range(20)]))
if len(sys.argv) > 2:
    fixture = os.path.abspath(sys.argv[2])
    require_fixture(fixture)
    keys = []
    p,key,read,finish,_ = session(80,24,"delay",binary=fixture)
    read(b"Loading")
    for _ in range(20):
        key(b"?")
        keys.append(read(b"Browse"))
        key(b"q")
        read(b"Loading")
    start = time.monotonic()
    key(b"\x03")
    finish()
    print("Help during delayed read p95 ms",p95(keys))
    print("Exit during delayed read ms", round((time.monotonic() - start)*1000, 2))
idle(1000)
idle(10000)
