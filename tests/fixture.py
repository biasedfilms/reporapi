"""Loopback HTTP fixture for explicitly instrumented debug builds."""
import base64
import json
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from threading import Thread
import time
from urllib.parse import urlsplit, parse_qs

GH_SCRIPT = """
import os, sys
assert "GH_TOKEN" not in os.environ and "GITHUB_TOKEN" not in os.environ
args = sys.argv[1:]
if args == ["auth", "token", "--hostname", "github.com"]:
    if os.getenv("MISSING"):
        sys.exit(1)
    print("dummy-helper-value")
elif args == ["--version"]:
    print("gh version 2.0.0")
else:
    assert args == ["auth", "login", "--hostname", "github.com"]
"""


class Response(Exception):
    def __init__(self, body, code, headers):
        self.body = json.dumps(body).encode() if code not in (204, 304) else b""
        self.code = code
        self.headers = headers


def start(home):
    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, *_):
            pass

        def request(self):
            assert self.headers["Host"] == f"127.0.0.1:{self.server.server_port}"
            assert self.headers["Accept"] == "application/vnd.github+json"
            assert self.headers["X-GitHub-Api-Version"] == "2026-03-10"
            assert self.headers["User-Agent"] == "reporapi/1.0.0"
            url = urlsplit(self.path)
            assert not url.netloc and not url.scheme
            if url.path != "/rate_limit":
                assert self.headers["Authorization"] in (
                    "Bearer dummy-env-value", "Bearer dummy-helper-value", "Bearer dummy-alt-value"
                )
            request = self.rfile.read(int(self.headers.get("Content-Length", "0")))
            if self.command != "GET":
                assert self.headers["Content-Type"] == "application/json"
            try:
                route(home, self.command, url, self.headers, request)
            except Response as result:
                try:
                    self.send_response(result.code)
                    for line in result.headers.splitlines():
                        name, value = line.split(":", 1)
                        self.send_header(name, value.strip())
                    self.send_header("Content-Length", str(len(result.body)))
                    self.end_headers()
                    self.wfile.write(result.body)
                except (BrokenPipeError, ConnectionResetError):
                    pass

        do_GET = do_PATCH = do_PUT = request

    class FixtureServer(ThreadingHTTPServer):
        def handle_error(self, request, client_address):
            if not isinstance(sys.exception(), (ConnectionResetError, BrokenPipeError)):
                super().handle_error(request, client_address)

    server = FixtureServer(("127.0.0.1", 0), Handler)
    Thread(target=server.serve_forever, daemon=True).start()
    return server.server_port


def route(home, method, url, headers, request):
    path = url.path
    mode = headers.get("X-Reporapi-Fixture-Case", "")
    with (home / "log").open("a") as f:
        print(method, path, time.monotonic(), file=f)
    state = home / "state"
    data = json.loads(state.read_text()) if state.exists() else {}

    def reply(body, code=200, headers=""):
        raise Response(body, code, headers)

    def blob(text):
        raw = text.encode()
        return dict(encoding="base64",content=base64.b64encode(raw).decode(),size=len(raw))

    def repo(n):
        return dict(id=n,owner=dict(id=42),full_name="demo/"+["","alpha","beta","gamma","delta","omega"][n],
                    description=data.get(str(n),"A small project 漢字"),homepage=None,
                    language="Rust",topics=data.get("topics",["tools"]),default_branch="main",
                    permissions=dict(admin=True,pull=True,push=True),license=dict(spdx_id="MIT"),
                    pushed_at="2026-12-10T00:00:00Z",fork=n==3,archived=n==4,visibility="private" if n==5 else "public",
                    stargazers_count=n,forks_count=0,open_issues_count=1)

    if path=="/rate_limit": reply({"rate":{"remaining":42}})
    if path=="/user":
        if mode=="expired": reply({},401)
        if mode=="delay": time.sleep(2)
        reply(dict(login="demo",id=43 if mode=="other" else 42))
    if path=="/user/repos":
        page=int(parse_qs(url.query)["page"][0])
        if mode=="failpage" and page==2: reply({},403)
        if mode=="cached" and headers.get("If-None-Match") == '"test"': reply({},304)
        if mode=="bad304": reply({},304)
        reply([repo(n) for n in ([1,3,4,5] if page==1 else [2])],headers='ETag: "test"\r\n'+('Link: <https://example.invalid/>; rel="next"\r\n' if page==1 else ''))
    n=2 if "/beta" in path else 1
    name="demo/"+("beta" if n==2 else "alpha")
    base="/repos/"+name
    sha="a"*40
    if method!="GET":
        payload=json.loads(request)
        if mode=="lost": reply({},503)
        if mode=="protected": reply({},409)
        if mode=="partial" and n==2: reply({},403)
        if method=="PATCH":
            assert path==base and set(payload)<=set(["description","homepage"])
            data[str(n)]=payload.get("description","")
            state.write_text(json.dumps(data))
            reply(repo(n))
        assert method=="PUT"
        if path.endswith("/topics"):
            assert set(payload)=={"names"}
            data["topics"]=payload["names"]
            state.write_text(json.dumps(data))
            reply(payload)
        assert path==base+"/contents/README.md"
        assert payload["branch"]=="main" and payload.get("sha")== (None if mode=="create" else sha)
        assert base64.b64decode(payload["content"])==b"new body\n"
        reply(dict(content=dict(sha="d"*40,path="README.md"),commit=dict(sha="f"*40)))
    if path==base:
        v=repo(n)
        if mode=="renumber": v["id"]=88
        if mode=="stale": v["description"]="Changed externally"
        if mode=="archived": v["archived"]=True
        if mode=="noadmin": v["permissions"]["admin"]=False
        if mode=="sensitive": v["description"]="token="+"Q"*30
        reply(v)
    if path==base+"/topics": reply(dict(names=data.get("topics",["tools"])))
    if path==base+"/branches/main": reply(dict(name="main"))
    if path==base+"/readme":
        if mode=="create":reply({},404)
        if mode=="deny":reply({},403)
        reply(dict(type="file",path="README.md",sha="b"*40 if mode=="old" else sha,**blob("old body\n")))
    if path==base+"/contents":reply([])
    if "/traffic/" in path:
        if mode=="deny": reply({},403)
        k=path.split("/")[-1]
        reply({"count":0,"uniques":0,k:[dict(timestamp="2026-12-21T00:00:00Z",count=0,uniques=0)]})
    if path==base+"/releases": reply([])
    if path==base+"/commits":reply([dict(sha=sha,commit=dict(committer=dict(date="2026-12-10T00:00:00Z")))])
    if path==base+"/commits/main":reply(dict(sha=sha,commit=dict(tree=dict(sha="b"*40))))
    candidate="password="+"Z"*28
    if path==base+"/git/trees/"+"b"*40:
        reply(dict(sha="b"*40,truncated=mode=="truncated",tree=[dict(type="blob",mode="100644",path=".env",sha="c"*40,size=len(candidate))]))
    if path==base+"/git/blobs/"+"c"*40:reply(dict(sha="c"*40,**blob(candidate)))
    reply({},404)
