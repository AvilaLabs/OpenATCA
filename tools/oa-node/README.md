# oa-node

A node of the network as a program (docs/NODE_NETWORK.md section 6d). It runs the state machine of
`oa-node-check` and the regional engine on a recording, and keeps its log on a disk.

**It is a test program. Nothing it writes is signed, and its traffic is a recording.** Every line it writes on standard output
says both, and no setting changes that.

    oa-node run FILE

`FILE` has one `name = value` on a line, and `#` before a remark:

| Name | Value |
|---|---|
| `member`, `members` | this node's number, from 0, and how many the network has (2 to 64) |
| `directory` | the node's folder, made when it is missing |
| `input_log` | an input log of the committed ZAU excerpt, as `oa-node-checkpoints` leaves it in its scratch folder |
| `time_zero_ms` | when the recording begins to be played, in milliseconds since 1970, the same at every node |
| `rate` | seconds of the recording in a second, 1 to 20; 1 when it is left out |
| `start` | `new` for the members a network begins with, `join` for one that comes later with no log. A folder that has a log goes on from it |
| `network` | `on` or `off`; off when it is left out |
| `peer` | one for each peer, `1 listen` or `1 dial /its/folder/peer-0.sock`. Of a pair, one listens, at `peer-N.sock` in its folder, and the other dials that |

The folder holds `identity`, `log`, `marks`, `checkpoints.txt` (one line for each checkpoint), `lock` and the sockets.
Whoever can open a socket can speak for that member, since nothing is signed.

What it does when the disk is full, fails or hangs is in OA-NOD-063 of `docs/requirements/node-network.md`.
