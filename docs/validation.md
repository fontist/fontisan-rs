# Unified validation: profiles, requirements and checks

Two validation systems existed: the Ruby gem's legacy `Validators::*` DSL
(layered validators, table predicate helpers) and the audit `CheckRegistry`
(independent check classes, which the Fontspector parity programme extends).
This is the one system both repositories implement.

**Canonical implementation**: `crates/fontisan/src/validation/` (this crate).
**Ruby mirror**: `lib/fontisan/validation/`. The profile YAML files are
byte-identical in both repositories:

* `crates/fontisan/src/validation/profiles/*.yml`
* `lib/fontisan/validation/profiles/*.yml`

and an equality test pins them.

## Vocabulary

* **Issue** — `audit::types::Issue`: `category`, `severity` (`info` | `warning`
  | `error` | `fatal`), `message`, `location` (optional). One issue model for
  every validation path.
* **Requirement** — one rule in a profile.
  * **model requirement** — a generic evaluator over the typed model,
    addressed by model paths (`table: OS/2`, `field: us_weight_class`);
  * **semantic requirement** — a named evaluator over a table model
    (`cmap_unicode_mapping`, `glyf_no_clipping`, ...);
  * **spot check** — `type: check`, `check: <code>` runs the named check
    registered under `<code>` (the audit checks; the Fontspector checks are
    checks).
* **Profile** — a named, ordered bundle of requirements plus metadata, stored
  as YAML.
* **Runner** — `validation::validate(&Font, profile: &str) -> Result<Vec<Issue>, ValidationError>`:
  resolves the profile (following `import`), evaluates the requirements in
  order, returns the issues. A requirement that fails to execute becomes the
  same fatal issue the audit runner already produces for checks:
  `Check <id> failed to execute: <class>: <message>`, with `category` = the
  requirement id.

## Model-driven rule

Every requirement and check reads the **typed model** (`sfnt::Font` and its
typed tables: `Head`, `Hhea`, `Maxp`, `Os2`, `Post`, `Name`, `Cmap`,
`LayoutTable`, `Outlines`, variation models, ...). No requirement or check
parses `table_data` bytes on the side.

When a check needs data the model does not carry, **extend the model** — add a
typed struct (or accessor) in `sfnt/`, with the same parse rules and quirks as
the Ruby model — and have the requirement read it. A check never grows its own
byte parser.

The typed models the validation rules and checks read are in `sfnt/`: `Hmtx`,
`Colr`/`Cpal`, `Gdef`, `Stat`, glyf headers/composites
(`Outlines::glyf_header`, `Outlines::glyf_composite`), the layout lookup
structures (`ScriptList`, `Script`, `LangSys`, `FeatureList`, `FeatureRecord`,
`LookupList`, `Lookup`), the CFF DICT model (`Cff`), the `prep` instruction
program (`Prep`), the structural cmap audit view (`CmapAudit`), and the
byte-level contract accessors (`Font::table_checksum`,
`Font::table_payload_len`, `Font::to_sfnt_bytes`, `Font::table_readable`,
`Font::table_nonempty`).

A model requirement's table is addressed by the requirement data; the field
resolver (`validation::model`) maps `table.field` onto the typed model's
fields. A field the model does not carry **for this table version** (e.g.
`maxp.max_points` on a version-0.5 `maxp`) is skipped — not an error. A field
name the model does not know at all is an `ArgumentError` (a broken profile,
surfacing as a fatal issue and caught by the profile self-test).

## Requirement schema (v1)

Common keys:

| key | required | meaning |
|---|---|---|
| `id` | yes | unique within a resolved profile; the `category` of its issues |
| `type` | yes | evaluator name (below) |
| `severity` | no (default `error`) | severity of the issues a model/semantic requirement raises |
| `description` | no | human text |

Profile keys: `name`, `description`, `import` (list of profile names,
depth-first, first occurrence wins by requirement id), `loading_mode`
(`metadata` | `full`), `severity_threshold` (`error` | `warning` | `info`,
metadata for consumers), `requirements`.

### Generic model requirements

All read the typed model through `validation::model`. If the table is absent
the requirement is skipped (`tables_required` is the rule that reports
absence). If the table is present but fails to parse, the requirement errors
(fatal issue).

| type | params | raises unless |
|---|---|---|
| `tables_required` | `tables: [tag]` | every listed table is present (one issue per missing table) |
| `field_one_of` | `table`, `field`, `values: [int]` | the field value is in `values` |
| `field_range` | `table`, `field`, `min?`, `max?`, `abs?` | the value (or `|value|` when `abs: true`) lies in the inclusive range |
| `field_relation` | `left`, `op`, `right` — model paths, `op` ∈ `< <= > >= == !=` | `left <op> right` |
| `field_any_nonzero` | `table`, `fields: [field]` | at least one field (or byte of a byte field) is non-zero |
| `field_all_nonzero` | `table`, `fields: [field]` | every field (or byte of a byte field) is non-zero |
| `field_nonempty` | `table`, `field` | the text/byte field is non-empty |
| `name_record` | `platform_id`, `encoding_id`, `language_id` | the `name` table has such a record |
| `name_value` | `name_id`, `pattern?` | the English name string exists, is non-empty, and matches the regex |

### Semantic requirements

Named evaluators over one table model; no parameters.

| type | raises unless |
|---|---|
| `cmap_unicode_mapping` | the chosen `cmap` subtable maps at least one codepoint |
| `cmap_bmp_coverage` | at least one mapped codepoint is in the BMP (<= U+FFFF) |
| `cmap_format4` | a format-4 subtable is present in the `cmap` |
| `cmap_glyph_indices` | every mapped glyph id is below `maxp.num_glyphs` |
| `glyf_accessible` | every glyph in `glyf` parses (glyf fonts only) |
| `glyf_no_clipping` | every non-empty glyph's bounding box lies inside `head`'s box |
| `glyf_valid_contours` | every simple glyph's contour count is non-negative |

### Named checks

`type: check`, `check: <code>` runs the check registered under `<code>` (the
audit check registry; Fontspector check codes are checks). The check emits its
own issues and severities; `severity` on the requirement is ignored.

`strict_spec` is an opt-in check reached only through the `strict` profile (it
is not in the default audit registry). It checks the OpenType specification
directly: directory tag order, overlap, file bounds, required tables per
flavor and zero padding; per-table checksums and `head.checkSumAdjustment`;
`loca` monotonicity/bounds, composite component GIDs, `cmap` mapped GIDs,
`hmtx` metric counts, GSUB/GPOS/GDEF layout offsets, and COLR structure and
references (`colr.glyph_id`, `colr.palette_index`, `colr.var_index`,
`colr.paint`, `colr.clip`, `colr.order`: glyph IDs against `maxp.numGlyphs`,
palette indices against `CPAL.numPaletteEntries` with `0xFFFF` the text
foreground colour, base glyph / clip record ordering and overlaps, paint and
LayerList resolution, `varIndexBase` sequences). Malformed tables yield
structured `strict_spec` issues rather than a fatal check failure. WOFF/WOFF2
input is validated over the decoded tables; WOFF2's synthetic layout skips the
sfnt directory checksum rules and WOFF1 `head.checkSumAdjustment`.

The same check also runs the Incremental Font Transfer rules
(`crate::ift::validate_font`, `docs/ift.md`) for fonts carrying `IFT ` or
`IFTX` tables: `ift.patch_map` (patch map parse errors), `ift.iftx_without_ift`,
`ift.compatibility_id` (equal `IFT `/`IFTX` IDs), `ift.charstrings` (CFF/CFF2
CharStrings offset and last-element rules) and `ift.structure`. Fonts without
IFT tables produce no IFT issues.

`ift` is also a standalone opt-in check code (`audit::IFT_REGISTRY`, resolved
by `audit::check_by_code("ift")`, kept out of the default audit registry so
parity goldens are unchanged). It emits the same findings as category `ift`
issues with `ift.<kind>` locations. No profile YAML references it: the profile
files are byte-identical to the fontisan Ruby mirror, so adding one requires a
matching Ruby check code.

### Dropped legacy checks

Three legacy `Validators` checks are vacuous and are not carried:
`maxp_truetype_metrics` (guaranteed by the parser), `checksum_valid` (a
placeholder that always returned true) and `embedding_permissions` (`fsType`
always exists).

## Profiles

| profile | imports | loading_mode | purpose |
|---|---|---|---|
| `basic` | — | metadata | the 8 `BasicValidator` checks as requirements |
| `font_book` | `basic` | full | basic + `FontBookValidator` checks |
| `opentype` | `font_book` | full | `OpenTypeValidator` checks |
| `web_font` | `basic` | full | `WebFontValidator` checks |
| `audit_default` | — | full | the 21 default audit checks (`type: check`) |
| `fontspector` | — | full | the 229-check Fontspector parity union (`type: check`: 153 implemented, 76 context-skipped) |
| `hint_bytecode` | — | full | the bounded TrueType bytecode and CFF hint check (`hinting_bytecode`; threshold `warning`) |
| `structural`, `ots`, `layout`, `variable`, `hinting`, `spec`, `per_table` | — | full | audit sub-profiles (check lists) |
| `indexability` | `basic` | metadata | legacy indexability profile (threshold `error`) |
| `usability` | `font_book` | full | legacy usability profile (threshold `warning`) |
| `production` | `opentype` | full | legacy production profile (threshold `warning`) |
| `spec_compliance` | `opentype` | full | legacy spec profile (threshold `info`) |
| `web` | `web_font` | full | web font readiness: requirements + `ots_compatibility`, `woff2_validation` |
| `default` | `basic`, `audit_default` | full | the one default profile: basic model requirements + the 21 default audit checks |
| `strict` | — | full | opt-in strict OpenType specification compliance (`strict_spec` check; threshold `warning`) |

`web` is the one legacy/audit name collision; its unified definition is the
union (web-font requirements plus the two web audit checks).

## Fontspector parity

The `fontspector` profile is the 229-check union of upstream Fontspector's
`opentype`, `universal` and `googlefonts` checks (audited against
`googlefonts/fontspector` `main` at `3e2236c`, crate versions
`profile-opentype` 1.9.2, `profile-universal` 1.10.3 and
`profile-googlefonts` 1.10.4):

* Upstream `opentype` has 52 checks; `universal` includes `opentype` for 130
  checks (78 universal-only + 52 OpenType); its crate also registers
  `fontbureau/ytlc_sanity` without adding it to a profile (the "~131" figure);
  `googlefonts` includes `universal` and excludes six checks in its profile,
  running 223 of the 229 union checks.
* The union of the three profiles is 229 unique check ids: 52 `opentype/*` +
  78 universal-only + 99 googlefonts-only (87 `googlefonts/*` + 12 others),
  with no missing or extra ids. The profile also keeps the six checks
  upstream's `googlefonts` profile excludes (`adobefonts/STAT_strings`,
  `cmap/format_12`, `empty_letters`, `no_mac_entries`,
  `typographic_family_name`, `vtt_volt_data`) and both
  `adobefonts/STAT_strings` and `STAT_strings`.
* 153 checks are implemented; 76 are deliberate per-font context skips
  (`audit::fontspector::CONTEXT_SKIPPED`, the same ids Ruby marks with
  `Checks::ContextSkippedCheck`): 40 collection/sibling-font checks, 19
  side-car file checks (`DESCRIPTION`/`METADATA.pb`/`LICENSE`), 9
  project-configuration checks, 4 network checks, 2 filename/repository path
  checks and 2 checks needing an external shaping/interpolation engine. They
  stay registered under their verbatim ids and return no issues, as
  Fontspector does without that context.
* `crates/fontisan/tests/fontspector_profile.rs` pins the 229 / 153 / 76
  counts, the profile-registry parity and the silent skip set;
  `crates/fontisan/tests/fontspector_parity.rs` compares the Rust audit
  output against the Ruby corpus goldens. The embedded `fontspector.yml` is
  byte-identical to the Ruby mirror.

## Entry points

Rust:

* `audit(..., validate: true)` / `audit_staged_profile(..., Some("default"))`
  runs the `default` profile; `validate: :fontspector` is the profile name
  `fontspector`; any profile name is accepted.
* `dir_row_profile` (audit_dir) takes the same profile name.
* FFI: `AUDIT_FLAG_VALIDATE` = `default`; `AUDIT_FLAG_FONTSPECTOR` =
  `fontspector`; `AUDIT_FLAG_PROFILE` (4) reads the profile name from the
  input prefix: `u32 BE profile-name length, profile name,` then the existing
  `u32 BE source-name length, source name, font bytes`. An unknown profile is
  the audit error surface the other audit failures use: status `ReadFailed`
  with `{"class":"ArgumentError","message":"Unknown profile: <name>"}` (the
  Ruby side raises `ArgumentError`).

Ruby (see `fontisan/docs/validation-unification.md`): `Fontisan.validate(path,
profile:)`, `Reference.audit(path, validate:)`, `audit_dir`, CLI `validate`,
`Scan` indexability — all call the same runner over the same YAML files.

## Work items

* fontist/fontisan-rs#32 — tracking (master)
* fontist/fontisan-rs#28 — validation core: profile YAML schema, requirement
  evaluators and runner
* fontist/fontisan-rs#29 — audit + FFI profile-name dispatch
* fontist/fontisan-rs#30 — typed model coverage for validation (Hmtx, Colr,
  Cpal, Gdef, Stat, glyf headers/composites, layout lookups)
* fontist/fontisan-rs#31 — audit checks read the typed model (remove raw
  `table_data`)
* fontist/fontisan#451 (master), #447–#450 — the Ruby mirror items (see the
  Ruby document)

## Model-driven refactor backlog

No raw `table_data` / `raw_table_data` reads remain in
`crates/fontisan/src/audit`: every former read is a typed model accessor
(`Font::hmtx`/`Colr`/`Prep`/`Cff`, `Font::cmap_audit`, `Font::table_checksum`,
`Font::table_payload_len`, `Font::to_sfnt_bytes`, `Font::table_readable`,
`Font::table_nonempty`).
