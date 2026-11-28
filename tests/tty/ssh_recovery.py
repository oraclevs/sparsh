#!/usr/bin/env python3
"""SSH survivability checks through a real, private, unprivileged sshd on loopback.
Starts its own sshd (temporary host key, key-only auth, port from SSH_TEST_PORT or 22823), never
touches the system's sshd, accounts or login shell, and runs sparsh with a disposable HOME.
Usage: SPARSH_BIN=target/release/sparsh python3 tests/tty/ssh_recovery.py"""
import os, pty, select, shutil, signal, subprocess, sys, tempfile, time

BIN = os.path.abspath(os.environ.get("SPARSH_BIN", "sparsh"))
SSHD = "/usr/sbin/sshd"
PORT = os.environ.get("SSH_TEST_PORT", "22823")
if not os.path.exists(SSHD) or not shutil.which("ssh"):
    print("skipped: sshd or ssh is not installed")
    sys.exit(0)

work = tempfile.mkdtemp(prefix="sparsh-ssh-")
for name in ("hostkey", "client"):
    subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", f"{work}/{name}"], check=True)
shutil.copy(f"{work}/client.pub", f"{work}/authorized_keys")
os.chmod(f"{work}/authorized_keys", 0o600)
open(f"{work}/sshd_config", "w").write(
    f"Port {PORT}\nListenAddress 127.0.0.1\nHostKey {work}/hostkey\nPidFile {work}/sshd.pid\n"
    f"AuthorizedKeysFile {work}/authorized_keys\nPasswordAuthentication no\nKbdInteractiveAuthentication no\n"
    "UsePAM no\nStrictModes no\nLogLevel ERROR\n")
sshd = subprocess.Popen([SSHD, "-D", "-f", f"{work}/sshd_config", "-E", f"{work}/sshd.log"])
time.sleep(1.0)
SSH = ["ssh", "-F", "/dev/null", "-p", PORT, "-i", f"{work}/client", "-o", "StrictHostKeyChecking=no",
       "-o", "UserKnownHostsFile=/dev/null", "-o", "BatchMode=yes", "-o", "LogLevel=ERROR", "127.0.0.1"]
results = []


def home(config):
    h = tempfile.mkdtemp(prefix="sparsh-sshhome-")
    os.makedirs(f"{h}/.sparsh/src")
    if config is not None:
        open(f"{h}/.sparsh/src/config.spar", "w").write(config)
    return h


def remote(h, command):
    return f"HOME={h} XDG_CACHE_HOME={h}/.cache XDG_DATA_HOME={h}/.local/share {command}"


def report(label, ok, detail=""):
    results.append(ok)
    print(("ok   " if ok else "FAIL ") + label)
    if not ok:
        print(detail)


def exec_(h, command, stdin=None):
    return subprocess.run(SSH + [remote(h, command)], input=stdin, capture_output=True, text=True, timeout=60)


def interactive(h, command, keys, wait=1.5):
    pid, fd = pty.fork()
    if pid == 0:
        os.execvp("ssh", SSH[:1] + ["-tt"] + SSH[1:] + [remote(h, command)])
    out = b""

    def drain(seconds):
        nonlocal out
        end = time.time() + seconds
        while time.time() < end:
            ready, _, _ = select.select([fd], [], [], 0.1)
            if ready:
                try:
                    data = os.read(fd, 65536)
                except OSError:
                    return
                if not data:
                    return
                if b"\x1b[6n" in data:
                    os.write(fd, b"\x1b[1;1R")
                out += data
    drain(wait + 1.0)
    for key in keys:
        os.write(fd, key.encode())
        drain(wait)
    try:
        os.kill(pid, signal.SIGKILL)
        os.waitpid(pid, 0)
    except OSError:
        pass
    os.close(fd)
    return out.decode("utf8", "replace")


try:
    broken = home("this is not spar {{{\n")
    r = exec_(broken, f"{BIN} -c 'echo remote-ok'")
    report("remote command with a broken config: stdout is only the command's", r.stdout == "remote-ok\n" and r.returncode == 0, repr(r))
    r = exec_(broken, f"{BIN} -c 'exit 7'")
    report("remote command exit status is the command's", r.returncode == 7, repr(r))
    r = exec_(broken, f"{BIN} --safe -c 'echo safe-ok'")
    report("remote command in safe mode", r.stdout == "safe-ok\n" and "safe mode" in r.stderr, repr(r))
    r = exec_(broken, f"{BIN}", stdin="echo piped\n")
    report("script on stdin over ssh", r.stdout == "piped\n", repr(r))
    s = interactive(broken, f"{BIN} --safe", ["echo via-ssh-safe\r", "pwd\r", "exit\r"])
    report("interactive safe mode over an ssh PTY", "sparsh[safe]" in s and "via-ssh-safe" in s, s[-600:])
    s = interactive(broken, f"exec -a -sparsh {BIN}", ["echo login-ok\r", "exit\r"])
    report("login-shell invocation (argv0 -sparsh) over an ssh PTY with a broken config", "login-ok" in s and "built-in defaults" in s, s[-600:])
    s = interactive(broken, f"{BIN}", ["echo outer\r", f"{BIN} --safe\r", "echo nested\r", "exit\r", "exit\r"])
    report("nested shell start over ssh", "outer" in s and "sparsh[safe]" in s and "nested" in s, s[-800:])
    corrupt = home("struct SparshConfig { aliases: List<Record> = []; };\nfunction configuration() -> SparshConfig { return SparshConfig(); };\n")
    exec_(corrupt, f"{BIN} -c true")
    comp = f"{corrupt}/.sparsh/.compiled"
    for name in os.listdir(comp):
        if name.endswith(".bin"):
            open(f"{comp}/{name}", "wb").write(b"garbage")
    r = exec_(corrupt, f"{BIN} -c 'echo after-corruption'")
    report("corrupt compiled artifacts over ssh recompile and run", r.stdout == "after-corruption\n" and r.returncode == 0, repr(r))
    # --- v1 final stability additions -------------------------------------------------------
    INFINITE = ("struct SparshConfig { aliases: List<Record> = []; };\n"
                "function configuration() -> SparshConfig { while true { } return SparshConfig(); };\n")
    fast = "SPARSH_CONFIG_TIMEOUT_SECS=1"
    hang = home(INFINITE)
    t0 = time.time()
    r = exec_(hang, f"{fast} {BIN} -c 'echo remote-after-hang'")
    report("remote command with a hanging config: killed at the deadline, command still runs",
           r.stdout == "remote-after-hang\n" and r.returncode == 0 and "timed out" in r.stderr and time.time() - t0 < 30, repr(r))
    t0 = time.time()
    r = exec_(hang, f"{fast} {BIN} -c 'echo again'")
    report("the same hanging config is not retried on the next login", r.stdout == "again\n" and "not tried again" in r.stderr and time.time() - t0 < 3, repr(r))
    s = interactive(hang, f"{fast} exec -a -sparsh {BIN}", ["echo login-after-hang\r", "exit\r"], wait=2.0)
    report("login shell (argv0 -sparsh) over ssh with a hanging config reaches a prompt", "login-after-hang" in s, s[-600:])
    r = exec_(broken, f"{BIN} -c 'echo a; reload; echo b'")
    report("commands after reload run over ssh", r.stdout.endswith("b\n") and r.stdout.startswith("a\n"), repr(r))
    r = exec_(broken, f"{BIN} -c 'prompt status'")
    report("prompt status over ssh without a tty", r.returncode == 0 and "active backend" in r.stdout and "\x1b" not in r.stdout, repr(r))
    rolled = home("struct SparshConfig { aliases: List<Record> = []; };\nfunction configuration() -> SparshConfig { return SparshConfig(); };\n")
    exec_(rolled, f"{BIN} -c true")
    open(f"{rolled}/.sparsh/src/config.spar", "a").write("// second\n")
    exec_(rolled, f"{BIN} -c reload")
    open(f"{rolled}/.sparsh/src/config.spar", "w").write("broken {{{\n")
    exec_(rolled, f"{BIN} -c 'config rollback 1'")
    for attempt in range(2):
        r = exec_(rolled, f"{BIN} -c 'config status'")
        report(f"rollback persists across reconnect #{attempt + 1}", '"property":"active generation","value":"1"' in r.stdout and "yes" in r.stdout, repr(r))
    exec_(rolled, f"{BIN} -c 'config disable'")
    r = exec_(rolled, f"{BIN} -c 'echo disabled-ok'")
    report("disabled configuration persists across reconnect", r.stdout == "disabled-ok\n" and "disabled" in r.stderr, repr(r))
    r = exec_(broken, f"PATH=/nonexistent {BIN} -c '/bin/echo abs-path-ok'")
    report("absolute-path execution with a broken PATH", r.stdout == "abs-path-ok\n", repr(r))
    r = exec_(broken, f"PATH=/nonexistent {BIN} -c '/bin/sh -c \"echo system-shell-ok\"'")
    report("system shell reachable from sparsh with a broken PATH", r.stdout == "system-shell-ok\n", repr(r))
finally:
    sshd.terminate()
    sshd.wait(timeout=10)
sys.exit(0 if all(results) else 1)
