# oa-ifc

The exchange between neighbouring facilities: a flight plan transfer, a handoff (initiate, accept,
retract) and a point-out, and the link they travel on. It is a core crate (`no_std`, no `unsafe`,
no clock, no I/O, no allocation after construction), class B of `docs/RULESET.md`. The crate
sends nothing itself; the caller hands it bytes and the time and takes bytes and events back.

The real domestic message definitions of ERAM and STARS are not public. What is public is the
shape of the exchange: the NAM interface document (NAS-IC-21009205 Rev G) gives the fields of a
handoff, the reply times and the retry rule, and JO 7110.65BB 5-4-5 to 5-4-7 and 13-1-15 give what
the controller does. This crate builds on those and marks every field it could not source. The
real definitions are a HOLE, tied to row x-08 of the plan: until they are in hand, the wire form
here is ours and a neighbour that speaks it is a simulation.

- `message` holds the sixteen kinds, their field rules and which carry a reference to an earlier
  message. `wire` encodes and decodes the one canonical text form, at most 192 bytes; a frame
  that is not exactly the canonical form of one message is refused, never repaired.
- `fields` lists every field of every kind in wire order with its source: public (document and
  rule named), ours (why), or UNSOURCED. A test pins the UNSOURCED set.
- `link` is the state machine: open, probe a silent neighbour, lose the link, send an exchange
  with a time-out by kind, send again twice under the same number, fail with a named cause, take
  requests once and answer a repeat the same way. Its `LinkCounters` include
  `coordination_peer_state_differs`, which counts an acknowledgement whose stated state or routing
  is not what we sent (row w5-06).
- `holding` is the standing check of a flight between the two sides: when two statements of what
  each holds are the same belief, how often they are made, and how long a flight may go without one
  that agrees before the controller is told.
- `notice` gives the fixed texts the controller reads when an exchange did not complete or the two
  sides differ (MSG-767 to MSG-778 and MSG-820 to MSG-824).
- `sim` is a simulated neighbour that answers on a link, can stay silent, state another picture,
  route to another sector, refuse, or have its wire cut. It shows the layer agrees with itself;
  it does not show it meets ERAM or STARS.

Requirements are OA-IFC-001 to OA-IFC-032 in `docs/requirements/interfacility.md`.
