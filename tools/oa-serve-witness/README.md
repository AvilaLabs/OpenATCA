# oa-serve-witness

The witness of a session served from two machines (OA-REG-143): a program on a third machine that says
which of the two engines may serve the displays. An engine's rule is `src/seat.rs` and its seat, which asks the
witness and the other engine and answers on `seat.sock`, is `src/chair.rs` (OA-REG-144). `regional-scale-load
--serve` and `--standby` take one with `--seat FOLDER,1|2,OTHER_SOCKET,WITNESS_SOCKET`.

    oa-serve-witness run FOLDER     answers on FOLDER/witness.sock until it is ended
    oa-serve-witness show FOLDER    prints the record, or `no record`

The folder is made when it is missing, and only its owner can open it. It holds:

| File | What it is |
|---|---|
| `record` | the session, the term, which engine serves and whether it serves ALONE, as text; in an engine's seat also which start of the machine |
| `record.part` | a record while it is written; the rename makes it `record` |
| `lock` | held by the program that answers for the folder; a second one is refused |
| `witness.sock` | where the engines and their supervisors ask; each connection is given a ticket first |

A record that cannot be read refuses the start. An old copy of it is never put back: the witness is given
an empty folder, and the engine that serves enrols it.

The program opens its folder through the sealed-data guard, so `OPENATCA_DATA` names a data root on its
machine, as for the other programs.

It is not the witness of `docs/NODE_NETWORK.md` section 5, which signs checkpoints. The two programs share
nothing, so that a fault of one does not take the other.
