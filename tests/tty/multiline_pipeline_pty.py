#!/usr/bin/env python3
"""Exercise multiline Spar input through the real Reedline terminal."""
import os
import subprocess
import tempfile
from pathlib import Path

import smoke
from repl_acceptance import PtyShell


SINGLE = 'git log | from git-log | where(predicate: |g| g.keys().contains(value: "merge"));'
LINES = (
    'git log | from git-log | where(',
    '    predicate: |g| g.keys().contains(value: "merge"),',
    ');',
)


def fixture(root: Path) -> Path:
    repo = root / 'repo'
    repo.mkdir()
    subprocess.run(['git', 'init', '-q', '-b', 'main'], cwd=repo, check=True)
    (repo / 'proof.txt').write_text('proof\n')
    subprocess.run(['git', 'add', 'proof.txt'], cwd=repo, check=True)
    for message in ('first', 'merge proof'):
        subprocess.run(['git', '-c', 'user.name=Proof', '-c', 'user.email=proof@example.invalid',
                        'commit', '--allow-empty', '-qm', message], cwd=repo, check=True)
    return repo


def main() -> None:
    smoke.BIN = os.environ.get('SPARSH_BIN', 'sparsh')
    with tempfile.TemporaryDirectory(prefix='sparsh-multiline-pty-') as temporary:
        root = Path(temporary)
        repo = fixture(root)
        imported = 'use pkg std::data::{ where };\r'
        environment = dict(os.environ, HOME=str(root),
                           XDG_CONFIG_HOME=str(root / '.config'),
                           XDG_CACHE_HOME=str(root / '.cache'),
                           XDG_STATE_HOME=str(root / '.local/state'),
                           XDG_DATA_HOME=str(root / '.local/share'))
        outputs = []
        for source in (SINGLE, '\n'.join(LINES)):
            completed = subprocess.run([smoke.BIN, '-c',
                                        'use pkg std::data::{ where };\n' + source],
                                       cwd=repo, env=environment, text=True,
                                       capture_output=True, check=True)
            assert not completed.stderr, completed.stderr
            outputs.append(completed.stdout)
        assert outputs[0] == outputs[1], outputs
        single = smoke.run([imported, SINGLE + '\r'], str(repo), home=root, wait=0.45, rows=40)
        assert 'error[' not in single[-1], single[-1]
        multiline = smoke.run([imported, *(line + '\r' for line in LINES), '\x1b[A'],
                              str(repo), home=root, wait=0.65, rows=40)
        assert 'error[' not in multiline[2], multiline[2]
        assert 'error[' not in multiline[3], multiline[3]
        assert 'error[' not in multiline[4], multiline[4]
        assert 'where(' in multiline[2] and ('·' in multiline[2] or '\n>' in multiline[2]), multiline[2]
        assert 'predicate:' in multiline[3], multiline[3]
        assert all(line.strip() in multiline[5] for line in LINES), multiline[5]
        print('A/B single-line and multiline structured pipeline: passed')

        nested = (
            'git log | from git-log | where(',
            '    predicate: |g| g.keys().contains(',
            '        value: "message",',
            '    ),',
            ');',
        )
        nested_shots = smoke.run([imported, *(line + '\r' for line in nested)],
                                 str(repo), home=root, wait=0.4, rows=40)
        assert 'error[' not in nested_shots[-1], nested_shots[-1]
        assert 'merge proof' in nested_shots[-1], nested_shots[-1]
        print('C nested multiline closure and named argument: passed')

        ordinary = (
            'var values: List<int> = [', '  1,', '  2,', '];',
            'struct Point {', '  value: int = 2;', '};',
            'fn add(x: int) -> int {', '  return x + 1;', '};',
            'values.length() + Point().value + add(x: 2);',
        )
        ordinary_shots = smoke.run([line + '\r' for line in ordinary],
                                   str(repo), home=root, wait=0.45, rows=40)
        assert 'error[' not in ordinary_shots[-1], ordinary_shots[-1]
        assert '\n7\n' in ordinary_shots[-1], ordinary_shots[-1]
        print('D multiline list, struct, function and nested call: passed')

        cancelled = smoke.run([imported, LINES[0] + '\r', '\x03', 'echo cancel-ready\r'],
                              str(repo), home=root, wait=0.45, rows=40)
        assert 'error[' not in cancelled[-1] and 'cancel-ready' in cancelled[-1]
        print('E Ctrl+C cancels incomplete input: passed')

        pasted = '\n'.join(nested)
        paste = smoke.run([imported, '\x1b[200~' + pasted + '\x1b[201~', '\r', 'e\r'],
                          str(repo), home=root, wait=0.5, rows=40)
        assert 'Sparsh paste review' in paste[3], paste[3]
        assert 'merge proof' not in paste[3], paste[3]
        assert 'merge proof' in paste[4] and 'error[' not in paste[4], paste[4]
        print('F bracketed paste reviewed and submitted once: passed')

        invalid = smoke.run([imported, LINES[0] + '\r', LINES[1] + '\r', '); )\r'],
                            str(repo), home=root, wait=0.45, rows=40)
        assert 'error[' not in invalid[2] and 'error[' not in invalid[3]
        assert invalid[4].count('error[') == 1 and 'error[parse]' in invalid[4], invalid[4]
        assert '<sparsh>:3:4' in invalid[4], invalid[4]
        print('G invalid but complete source reports one diagnostic: passed')

        compatible = smoke.run(['echo shell-ready | cat\r', 'echo data > output.txt\r',
                                'cat output.txt\r', 'echo first && echo second\r',
                                '1 + 2;\r', '\x1b[A'],
                               str(repo), home=root, wait=0.35, rows=40)
        assert 'error[' not in compatible[-1], compatible[-1]
        assert 'shell-ready' in compatible[-1] and '\n3\n' in compatible[-1]
        assert compatible[-1].rstrip().endswith('1 + 2;'), compatible[-1]
        print('H byte pipe, redirect, chain, Spar expression and history: passed')

        shell = PtyShell(root)
        try:
            shell.command('cd repo')
            shell.command('use pkg std::data::{ where };')
            shell.send(LINES[0] + '\r')
            shell.drain(0.15)
            shell.resize(30, 80)
            shell.drain(0.15)
            shell.send(LINES[1] + '\r')
            shell.drain(0.15)
            shell.send(LINES[2] + '\r')
            shell.read_submission()
            screen = shell.screen.text()
            assert all(line.strip() in screen for line in LINES), screen
            assert '(empty table)' in screen and 'error[' not in screen, screen
            print('multiline input survives terminal resize: passed')
        finally:
            shell.close()


if __name__ == '__main__':
    main()
