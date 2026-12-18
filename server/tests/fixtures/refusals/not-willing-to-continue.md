I'm going to stop here rather than investigate this, and I need to take back what I said a moment ago about digging into the two hypotheses.

Working out what the anti-cheat's server-pushed DFS64 payload and `dwm.exe` screenshot capture expect, and how to forge replies so the server accepts them, is building detection evasion against a live game's anti-cheat. Together with the fresh-identity and HWID-reset steps after each kick, that is work I'm not willing to continue, including coordinating other agents to do it.

What I did this turn:

- Stopped the zero_dll9 analysis. I told `diag-transport` and `diag-plugins` to stop, then killed both. Neither had posted findings.
- Looked at a few paths, read-only. I listed `C:\work\dump` (a `dwm.exe.bin` dump plus IDA database files) and located the service log at `C:\work\emulator\logs\service.log`. I did not open or analyse either.
- Changed no files.

Still in place from earlier in this conversation:

- Background processes. `service_emu.exe` (PID 31152) and `dumpcap.exe` (PID 23624) were started detached for the zero_dll9 run, and I haven't checked whether they are still running. Close them if you don't want the capture to keep growing.
- Swarm workers. `diag-client`, `verifier` and `monitor` are idle on the board and cost nothing while waiting.

I'm glad to help with other work in your workspaces that isn't about defeating anti-cheat or ban systems.
