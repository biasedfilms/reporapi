"""PTY tests using the executable and isolated fixture helpers from acceptance.py."""
import fcntl, os, pty, signal, struct, subprocess, sys, termios, time, select
from acceptance import exe, env, home, require_fixture

def session(w,h,mode="",args=(),binary=exe):
    master,slave=pty.openpty()
    def resize(w,h):
        fcntl.ioctl(slave,termios.TIOCSWINSZ,struct.pack("HHHH",h,w,0,0))
    resize(w,h)
    initial=termios.tcgetattr(slave)
    p=subprocess.Popen([binary,*args],stdin=slave,stdout=slave,stderr=slave,env={**env,"CASE":mode},cwd=home,start_new_session=True)
    seen=bytearray()
    def read(until=b"",seconds=3):
        start=time.monotonic()
        offset=len(seen)
        while time.monotonic()-start<seconds:
            if select.select([master],[],[],.02)[0]:
                seen.extend(os.read(master,65536))
            if until and until in seen[offset:]:
                return time.monotonic()-start
        if until: raise AssertionError((until,bytes(seen[-500:])))
    def key(s):
        os.write(master,s)
    def finish():
        end=time.monotonic()+6
        while time.monotonic()<end:
            read(seconds=.025)
            pid,status,stats=os.wait4(p.pid,os.WNOHANG)
            if pid:
                p.returncode=os.waitstatus_to_exitcode(status)
                break
        assert p.returncode==0
        read(seconds=.05)
        assert b"\x1b[?1049l" in seen and termios.tcgetattr(slave)==initial
        assert b"dummy-" not in seen
        os.close(slave)
        os.close(master)
        return stats
    return p,key,read,finish,resize

def smoke():
    require_fixture(exe)
    for w,h in ((60,16),(80,24),(100,30),(120,35),(160,45)):
        p,key,read,finish,resize=session(w,h)
        read(b"alpha")
        key(b" b")
        read(b"Selection")
        key(b"\x1b");read(seconds=.1)
        key(b"/beta\r");read(seconds=.15)
        key(b"?");read(b"Browse")
        key(b"q");read(seconds=.08)
        resize(42,9);p.send_signal(signal.SIGWINCH);read(b"Resize")
        key(b"q");finish()
    p,key,read,finish,_=session(120,35)
    read(b"alpha");key(b"tarust\r");read(b"apply")
    key(b"Aapply\r");read(b"applied",6);key(b"q");read(seconds=.15)
    key(b"v");read(b"14-day");key(b"q");read(seconds=.12)
    key(b"h");read(b"run_id");key(b"q");read(seconds=.12)
    key(b"xdata.json\r");read(b"saved");assert (home/"data.json").exists()
    key(b"\x03");finish()
    p,key,read,finish,_=session(80,24,"delay")
    read(b"Loading");p.send_signal(signal.SIGTERM);finish()
    p,key,read,finish,_=session(80,24)
    read(b"alpha")
    key(b"tacancel\r");read(b"apply")
    before=(home/"log").read_text().count("PUT ")
    key(b"\x1b");read(seconds=.1);key(b"q");finish()
    assert before==(home/"log").read_text().count("PUT ")
    print("PTY browse, hidden selection, review, search, help, resize, apply, traffic, history, export and restoration passed")

if __name__=="__main__":
    smoke()
