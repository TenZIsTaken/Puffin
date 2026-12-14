"""Exercise the launcher pipe with temporary files and stand-ins for all processes."""
import io
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import MagicMock, patch

import puffin


class LauncherCloseTests(unittest.TestCase):
    def play(self, request, *, enabled=True, lazy=True, profile=False, polls=None, failure=None):
        read, write = os.pipe()
        with os.fdopen(write, "wb") as pipe:
            pipe.write(request)
        child, monitor = MagicMock(), MagicMock()
        child.__enter__.return_value = child
        child.poll.return_value = None
        child.poll.side_effect = polls
        child.returncode = 0
        monitor.__enter__.return_value = monitor
        monitor.wait.return_value = 0
        options = dict(PUFFIN_LAUNCHER_STDIN=str(int(enabled)), PUFFIN_LAZY_CACHE=str(int(lazy)),
                       PUFFIN_PROFILE_MEMORY=str(int(profile)))
        with tempfile.TemporaryDirectory() as scratch, os.fdopen(read, "rb") as pipe:
            root = Path(scratch)
            (root / "bin").mkdir()
            (root / "target/macos").mkdir(parents=True)
            for path in ("puffin.exe", "d3dcompiler_47.dll", "target/macos/memory"):
                (root / path).touch()
            ctx = (root / "wine", root, {"WINEPREFIX": "fake", "LARP_LAZY_PIPELINES": "1"}, None)
            with patch.multiple(puffin, ROOT=root, TOOLS=root), patch.dict(os.environ, options), \
                    patch.multiple(sys, stdin=pipe, stdout=io.StringIO(), stderr=io.StringIO()), \
                    patch.object(subprocess, "Popen", side_effect=[child, monitor]) as spawn, \
                    patch.object(subprocess, "run", side_effect=failure) as close:
                close.return_value.returncode = 0
                puffin.launch_windows(ctx, root / "puffin.exe", "run", "--execute", game=root / "game/title")
                self.assertEqual("CLOSE_FAILED" in sys.stdout.getvalue().splitlines(), failure is not None)
            self.assertEqual(spawn.call_count, 2 if profile else 1)
            for call in spawn.call_args_list:
                self.assertEqual(call.kwargs["stdin"], subprocess.DEVNULL if enabled else None)
            if profile:
                monitor.wait.assert_called_once_with()
            child.wait.assert_called_once_with()
            child.kill.assert_not_called()
            child.terminate.assert_not_called()
            return spawn.call_args_list[0], close

    def test_close_targets_only_the_staged_title_with_its_sandbox_and_private_log(self):
        for lazy, name in ((False, "puffin.exe"), (True, puffin.LAZY_EXE)):
            launch, close = self.play(b"close\n", lazy=lazy, profile=lazy)
            close.assert_called_once()
            command = launch.args[0]
            self.assertEqual(command[-3].name, name)
            self.assertEqual(close.call_args.args[0], [*command[:-3], "taskkill", "/IM", name])
            self.assertEqual(close.call_args.kwargs, launch.kwargs)

    def test_no_request_for_eof_incomplete_or_invalid_input(self):
        for line in (b"", b"close", b"close /F\n", b"kill\nclose\n", b"\xff"):
            self.play(line)[1].assert_not_called()

    def test_shell_stdin_is_not_a_command_channel(self):
        self.play(b"close\n", enabled=False)[1].assert_not_called()

    def test_game_exited_while_request_was_read(self):
        self.play(b"close\n", polls=[None, 0])[1].assert_not_called()

    def test_failed_close_still_waits_for_game_and_sampler(self):
        self.play(b"close\n", profile=True, failure=OSError("stand-in"))[1].assert_called_once()


if __name__ == "__main__":
    unittest.main()
