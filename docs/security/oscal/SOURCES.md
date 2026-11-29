# Source provenance

- Upstream: [NIST OSCAL content](https://github.com/usnistgov/oscal-content), release tag `v1.5.0`.
- Release commit: `78650f02ad9321bb7b817846f8fbd4f2bcd620de`.
- Source object: [HIGH resolved-profile catalog JSON](https://raw.githubusercontent.com/usnistgov/oscal-content/78650f02ad9321bb7b817846f8fbd4f2bcd620de/nist.gov/SP800-53/rev5/json/NIST_SP-800-53_rev5_HIGH-baseline-resolved-profile_catalog.json).
- Historical evidence-package record: [pinned catalog manifest](https://github.com/AvilaLabs/OpenATCA-evidence/blob/4e95a3642771666f6bd4278108445830dbdbbffd/packages/oscal-high/manifest.json#L26). The catalog is fetched by its pinned URL and verified against the stated byte length and SHA-256; it is not checked into the current product tree.
- Byte length: `4,637,935`.
- SHA-256: `e2c1a3dbc1d003ce2aea7e70f64527b17fea3a032b972a5fcb8645d1a75f9ed0`.
- Catalog metadata version: `5.2.0`; OSCAL metadata version: `1.2.2`.
- Resolved-profile metadata title: `Electronic (OSCAL) Version of NIST Special Publication 800-53 Revision 5.1.1 HIGH IMPACT BASELINE`; its `version` field is `5.2.0`. The source title/version discrepancy is retained verbatim rather than silently corrected.

The fetched pinned OSCAL catalog is the source for the selected control and enhancement inventory. `control-map.json` records the inventory and engineering evidence disposition; the statuses are not an authorization decision or a claim of NIST/FAA compliance.
