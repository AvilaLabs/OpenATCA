# oa-log-link

The log of a session served from two machines, over a link. What is sent, what a cut link means and the
limits are OA-REG-151 in `docs/requirements/regional-session.md`.

    oa-log-link keep COPY SOCKET      on the standby's machine: listens on SOCKET and writes into COPY
    oa-log-link send FOLDER SOCKET    on the engine's machine: connects to SOCKET and sends what FOLDER holds

Both speak on a Unix socket and neither opens a network port. Between machines the bytes are carried from
one socket to the other by the gateway of row w5-08; a plain relay does so for tests.

Beside its socket the sender keeps what the keeper last said of the log, in two numbers of 8 bytes each,
little end first: the bytes the copy has and the bytes it has on its disk.

| File | What it is |
|---|---|
| `SOCKET.pair` | the newest pair, replaced by a rename |
| `SOCKET.answers` | a socket that says the pair to whoever connects, and again each time the keeper says it; a byte sent to it asks the keeper at once |

The copy folder is made when it is missing, only its owner can open it, and it serves one session. The
programs open files through the sealed-data guard, so `OPENATCA_DATA` names a data root on their machines,
as for the other programs.
