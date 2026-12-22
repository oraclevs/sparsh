#!/usr/bin/env python3
"""PTY checks for startup recovery: safe mode, a login shell started the way sshd
starts it (argv[0] = "-sparsh"), a broken configuration, a corrupt compiled store
and a crashed earlier start. Every check runs against a disposable HOME.
Usage: SPARSH_BIN=target/release/sparsh python3 tests/tty/recovery_pty.py"""
import os, sys, tempfile

sys.path.insert(0, os.path.dirname(__file__))
from smoke import run  # noqa: E402

VALID = 'struct SparshConfig {};\nfn configure() -> SparshConfig { return SparshConfig(); };\n'


def make_home(source):
    home = tempfile.mkdtemp(prefix="sparsh-recovery-")
    os.makedirs(os.path.join(home, ".config", "sparsh"))
    if source is not None:
        with open(os.path.join(home, ".config", "sparsh", "config.spar"), "w") as f:
            f.write(source)
    return home


def check(label, argv, steps, expect, forbid=(), home=None, env=None, wait=1.0):
    home = home or make_home("this is not spar {{{\n")
    screen = run(steps, home, wait=wait, home=home, argv=argv, env_overrides=env)[-1]
    ok = all(e in screen for e in expect) and not any(f in screen for f in forbid)
    print(("ok   " if ok else "FAIL ") + label)
    if not ok:
        print(screen)
    return ok


def main():
    results = [
        check("safe mode over a broken config shows the safe prompt and works",
              ["sparsh", "--safe"], ["pwd\r", "echo alive\r", "cd /tmp\r", "pwd\r"],
              ["sparsh[safe]", "alive", "/tmp"], ["error[parse]"]),
        check("safe mode: config status reports it", ["sparsh", "--no-config"], ["config status\r"],
              ["safe mode", "true"]),
        check("login shell (argv0 -sparsh) with a broken config still gives a prompt",
              ["-sparsh"], ["echo login-ok\r"], ["built-in defaults", "login-ok"]),
        check("SPARSH_SAFE=1 selects safe mode", ["sparsh"], ["echo e\r"], ["sparsh[safe]"], env={"SPARSH_SAFE": "1"}),
    ]
    # Corrupt store + broken source: falls to defaults, shell usable.
    home = make_home(VALID)
    from subprocess import run as sh
    env = dict(os.environ, HOME=home, XDG_CACHE_HOME=home + "/.cache", XDG_DATA_HOME=home + "/.local/share")
    bin_ = os.environ.get("SPARSH_BIN", "sparsh")
    sh([bin_, "-c", "true"], env=env, capture_output=True)
    comp = os.path.join(home, ".cache", "sparsh", ".compiled")
    for name in os.listdir(comp):
        if name.endswith(".bin"):
            open(os.path.join(comp, name), "wb").write(b"garbage")
    open(os.path.join(home, ".config", "sparsh", "config.spar"), "w").write("broken {{{\n")
    results.append(check("corrupt store and broken source still reach a prompt", ["sparsh"],
                         ["echo survived\r", "config doctor --no-compile\r"], ["survived"], home=home))
    # A start that died while loading configuration is bypassed once.
    home = make_home(VALID)
    sh([bin_, "-c", "true"], env=dict(env, HOME=home), capture_output=True)
    os.makedirs(os.path.join(home, ".local", "state", "sparsh", ".boot"), exist_ok=True)
    open(os.path.join(home, ".local", "state", "sparsh", ".boot", "4194300"), "w").close()
    results.append(check("a crashed earlier start is bypassed once", ["sparsh"], ["echo after-crash\r"],
                         ["never finished loading", "sparsh[no-config]", "after-crash"], home=home))
    results.append(check("the next start loads configuration again", ["sparsh"], ["config status\r"],
                         ["loaded"], forbid=["never finished"], home=home))
    # A startup() that fails (returns an error) or throws must not end the only shell.
    failing = VALID + 'fn startup() -> ShellResult<int, string> { return err(error: "startup boom"); };\n'
    failing_home = make_home(failing)
    sh([bin_, "-c", "reload"], env=dict(os.environ, HOME=failing_home,
       XDG_CONFIG_HOME=failing_home + "/.config", XDG_CACHE_HOME=failing_home + "/.cache",
       XDG_STATE_HOME=failing_home + "/.local/state", XDG_DATA_HOME=failing_home + "/.local/share"),
       check=True, capture_output=True)
    results.append(check("a failing startup() reports the error and still gives a prompt", ["sparsh"],
                         ["echo prompt-ok\r"], ["startup boom", "prompt-ok"], home=failing_home))
    results.append(check("safe mode never runs startup()", ["sparsh", "--safe"],
                         ["echo prompt-ok\r"], ["prompt-ok"], forbid=["startup boom"], home=make_home(failing)))
    sys.exit(0 if all(results) else 1)


if __name__ == "__main__":
    main()
