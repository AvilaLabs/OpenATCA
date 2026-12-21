# `oa-asterix`

This crate contains ASTERIX codec profiles for CAT021, CAT048 and CAT062, and a minimal CAT034
profile (Ed 1.29: I034/010, 000, 030, 020 and 041 typed, 070, 090, 100, 110, 120, RE and SP kept
raw; I034/050 and I034/060 are refused) for the north-marker and sector-crossing messages a feed
liveness check reads. It also has a CAT020 profile (multilateration target reports, read from the Ed 1.8 definition;
I020/010, 020, 140, 041, 042, 161, 170, 070, 090, 220, 245, 105 and 500 typed, the others kept raw by length) and a
CAT019 profile (multilateration system status; I019/010, 000, 140 and 550 typed, 551, 552, 553, 600, 610 and
620, RE and SP kept raw). The C surface and the bindings do not carry CAT019, CAT020 or CAT034. Accepted editions, supported items and limitations are listed in the [ASTERIX API proposal](https://github.com/AvilaLabs/OpenATCA/blob/main/docs/core-api/formats/asterix.md).

**Tier: Preview by category/profile.** The proposed external package name in Cargo metadata is
not reserved or published.
