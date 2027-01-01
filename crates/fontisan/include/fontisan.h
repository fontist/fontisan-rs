/* fontisan C ABI, version 3. Hand-maintained; layout is checked by
 * crates/fontisan/tests/ffi_abi.rs. Additive declarations (new structs,
 * functions, op codes and appended status/kind values) keep the version;
 * changing an existing struct layout or the semantics of an existing call
 * bumps FONTISAN_ABI_VERSION. */
#ifndef FONTISAN_H
#define FONTISAN_H
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define FONTISAN_MAGIC 0x4E415346u /* "FSAN" little-endian */
#define FONTISAN_ABI_VERSION 3u

enum {
  FONTISAN_OK = 0,
  FONTISAN_E_NULL = 1,
  FONTISAN_E_BAD_MAGIC = 2,
  FONTISAN_E_ABI_MISMATCH = 3,
  FONTISAN_E_BAD_STRUCT_SIZE = 4,
  FONTISAN_E_UNKNOWN_OP = 5,
  FONTISAN_E_PANIC = 6,
  FONTISAN_E_INVALID_ARG = 7,
  FONTISAN_E_CONVERT_FAILED = 8,
  /* read / audit failed: the error message is JSON {"class","message","causes":[{"class","message"}]},
   * the Ruby error surface (audit load failures are wrapped as BaseCommand does). */
  FONTISAN_E_READ_FAILED = 9,
  /* dfont / Type 1: not read natively; serve the file with the Ruby engine. */
  FONTISAN_E_UNSUPPORTED = 10,
  /* A non-null handle pointer does not carry the live-handle magic. */
  FONTISAN_E_INVALID_HANDLE = 11
};

/* Error kinds: fontisan_result.error_kind, 0 on success. Switch on this, not on the message.
 * Append only; values never change. Added after ABI 1 shipped without a bump: the result block
 * is engine-allocated and read-only, so callers built against the 64-byte result still work;
 * header.struct_size >= 72 (64-bit) says the field is present. */
enum {
  FONTISAN_KIND_NONE = 0,
  FONTISAN_KIND_INVALID_FONT = 1,        /* not a readable font / malformed structure */
  FONTISAN_KIND_INVALID_AXIS = 2,        /* unknown variation axis tag */
  FONTISAN_KIND_INVALID_COORDINATES = 3, /* axis value out of range or not finite */
  FONTISAN_KIND_IO = 4,                  /* file-system / I/O failure */
  FONTISAN_KIND_UNSUPPORTED = 5,         /* not served natively; caller serves it */
  FONTISAN_KIND_SUBSETTING = 6,
  FONTISAN_KIND_CORRUPTED_TABLE = 7,
  FONTISAN_KIND_MISSING_TABLE = 8,
  FONTISAN_KIND_INVALID_ARGUMENT = 9,
  FONTISAN_KIND_TRUNCATED = 10,          /* data ended early (EOFError / IOError) */
  FONTISAN_KIND_OTHER = 11               /* Fontisan::Error, panic, ...: use the message */
};

#define FONTISAN_OP_ECHO 0u
/* input = 16-byte prefix (u32 BE target 0 ttf/1 otf/2 woff/3 woff2/4 ttc/5 otc/6 svg/7 type1/8 dfont,
 * u32 BE source hint
 * (0 ttc legacy default / 1 ttc / 2 otc: the caller's .ttc/.otc extension decision for a
 * ttcf input — decides copy vs repack), i64 BE timestamp) + font bytes; payload =
 * converted font. Failure message is "<ruby class>: <message>" with status
 * FONTISAN_E_CONVERT_FAILED. */
#define FONTISAN_OP_CONVERT 1u
/* input = 16-byte prefix (u32 BE member index, u32 BE source hint as OP_CONVERT
 * (decides the basename extension .ttf vs .otf), 8 reserved) + collection;
 * payload = u32 BE basename length, basename, member bytes. */
#define FONTISAN_OP_EXTRACT 2u
/* Encode a single-font sfnt as WOFF2. input = 8-byte little-endian i64 Unix timestamp, then the
 * sfnt bytes. flags bit 0: use the timestamp for head.modified (else the clock); flags bits
 * 8..15: Brotli quality + 1 (0 = default 11). The result payload is the WOFF2 file. */
#define FONTISAN_OP_WOFF2_ENCODE 3u
#define FONTISAN_WOFF2_FLAG_TIMESTAMP 1u
/* input = u32 BE axis count N, N x (4-byte axis tag, i32 BE 16.16 user value),
 * then the font bytes (ttf/woff/woff2); axes left out take their fvar default.
 * payload = the static instance (gvar fonts only), as Ruby Variable::Instancer#instance.
 * Failure message is "<ruby class>: <message>" with FONTISAN_E_CONVERT_FAILED. */
#define FONTISAN_OP_INSTANCE 7u
/* input = 16-byte prefix (u32 BE profile 0 pdf/1 web/2 minimal/3 full, u32 BE
 * glyph count N, u32 BE retained axis count A, 4 reserved) + N u32 BE glyph
 * ids + A 4-byte axis tags (A=0 is the legacy shape) + font bytes; payload =
 * the subset font. Failure message is "<ruby class>: <message>" with status
 * FONTISAN_E_CONVERT_FAILED. */
#define FONTISAN_OP_SUBSET 6u
/* Glyph ids kept for a set of codepoints (#192 gap 1). input = u32 BE basename length L, L UTF-8
 * basename bytes, u32 BE codepoint count N, N u32 BE codepoints, then the font bytes. payload =
 * N' u32 BE glyph ids (sorted, unique). Failure message is "<ruby class>: <message>" with status
 * FONTISAN_E_CONVERT_FAILED. */
#define FONTISAN_OP_GLYPH_IDS 12u
/* Per-glyph outline hashes (#192 gap 2). input = u32 BE face index, 12 reserved,
 * then the font bytes (single sfnt / collection face / woff, woff2). payload = JSON
 * {"kind":"glyf"|"cff"|"cff2"|null,"hashes":[hex...]} (the Ruby canonical shape).
 * Failure message is "<ruby class>: <message>" with FONTISAN_E_CONVERT_FAILED. */
#define FONTISAN_OP_OUTLINE_HASHES 4u

/* Read-side ops. Every success payload is "packed rows": u32 BE row count, then per row a u32 BE
 * byte length and that many bytes of UTF-8 JSON (the facade's canonical documents).
 *
 * READ   input = font bytes; flags: FONTISAN_READ_METADATA (else full), FONTISAN_READ_LAZY.
 *        One row per face (Reference.read). Fails whole on the first error.
 * AUDIT  input = [profile-name prefix when FONTISAN_AUDIT_PROFILE] u32 BE name length, source file
 *        name, font bytes; flags: FONTISAN_AUDIT_VALIDATE (the "default" profile),
 *        FONTISAN_AUDIT_FONTSPECTOR (the Fontspector universal checks), FONTISAN_AUDIT_PROFILE
 *        (input starts with u32 BE profile-name length, profile name; any validation profile;
 *        an unknown name fails as FONTISAN_E_READ_FAILED with the ArgumentError JSON, like
 *        the other audit failures).
 *        One row per face (audit report; nil and empty lists omitted).
 * SCAN   input = UTF-8 file or directory path (directory: recursive, sorted by path, extensions
 *        ttf otf ttc otc woff woff2 dfont pfb pfa). One row per scan row; status "unsupported"
 *        rows (dfont, Type 1) are for the caller to serve.
 * AUDIT_DIR  input = UTF-8 path (preceded by the profile-name prefix when FONTISAN_AUDIT_PROFILE
 *        is set); flags: FONTISAN_AUDIT_VALIDATE, FONTISAN_AUDIT_FONTSPECTOR,
 *        FONTISAN_AUDIT_PROFILE. One row per file:
 *        {path, status ok|unsupported|error, reports | error:{class,message,causes}}. */
/* 5th-edition (ISO/IEC 14496-22:2026) inspection: input = font bytes; payload = JSON
 * {"features", "extended_tables", "glyph_count", "varc", "avar", "validation"}.
 * Additive (new op code). Load failures use the FONTISAN_E_READ_FAILED surface. */
#define FONTISAN_OP_EDITION5 16u
/* Face facts (additive, ABI 3): input = 16-byte prefix (u32 BE face index, 12 reserved) + font
 * bytes (ttf/otf/ttc/otc/woff/woff2). payload = the canonical per-face facts JSON (Ruby
 * Reference.facts schema; Font::face_facts_json()):
 * {"index":N,"format":"ttf",
 *  "names":{family,style,legacy_family,legacy_style,legacy_family_split,wws,family_aliases,
 *  style_aliases,full_name,postscript_name} | null,
 *  "traits":{weight,italic},
 *  "kind":{format,class,panose[10]},
 *  "group":{group,native},
 *  "line_metrics":{units_per_em,ascent,descent,leading,typo_ascent,cap_height,x_height} | null,
 *  "vertical":{em_box:[top,bottom],em_box_source,declared_em_box,ideographic_em_box,icf_box},
 *  "features":{tags:[...],stylistic_sets:{"1":"name",...}},
 *  "variable":bool,"axes":[{tag,min_raw,default_raw,max_raw,name_id}],"named_instance_count":N,
 *  "coverage":{codepoints:N}}.
 * Font units are integers rounded half away from zero; axes carry raw 16.16 values.
 * Load failures use FONTISAN_E_READ_FAILED. */
#define FONTISAN_OP_FACE_FACTS 17u
/* Instance PostScript name (Adobe TN #5902; additive, ABI 3): input = u32 BE face index,
 * u32 BE axis count N, N x (4-byte axis tag, i32 BE 16.16 user value), then font bytes.
 * payload = UTF-8 PostScript name; empty payload when the font is static (None). */
#define FONTISAN_OP_INSTANCE_PSNAME 18u
/* Light table-directory scan (additive, ABI 3): input = UTF-8 path of one font file.
 * payload = packed rows (as OP_READ): u32 BE row count, then per row u32 BE length + UTF-8 JSON
 * {index,family,style,legacy_family,legacy_style,legacy_family_split,wws,family_aliases,
 *  style_aliases,full_name,postscript_name,group,native,format,class,panose,variable}.
 * Reads only the table directory and name/OS/2/meta/post (cmap when needed); caps: 256 faces,
 * 1 MiB name, 64 KiB small tables, 4 MiB cmap; faces without an outline table are skipped. */
#define FONTISAN_OP_SCAN_META 19u
/* Text-level shaping (additive, ABI 3): input = u32 BE font length F, u32 BE face index, F font
 * bytes, then shape parameters: flags u32 (bit 0 vertical, bit 1 unjoined), feature_count u32,
 * language_len u32, map_mode u32 (0 identity, 1 uppercase, 2 lowercase), feature_count x 16-byte
 * features (tag[4], start u32, end u32, enabled u32 0/1), language_len UTF-8 BCP 47 bytes, then
 * UTF-8 text. payload = JSON {"glyphs":[{gid,cluster,x_advance,y_advance,x_offset,y_offset,rtl,
 * safe_tatweel_before},...]}. Shaping failures use FONTISAN_E_CONVERT_FAILED. */
#define FONTISAN_OP_SHAPE_TEXT 20u
#define FONTISAN_OP_READ 8u
#define FONTISAN_OP_AUDIT 9u
#define FONTISAN_OP_SCAN 10u
#define FONTISAN_OP_AUDIT_DIR 11u
/* W3C Incremental Font Transfer (IFT; W3C CR draft 2025-11-18). Additive ops.
 * IFT_INSPECT: input = font bytes (ttf/otf/woff/woff2); payload = JSON
 *   {incremental, valid, tables:[...], issues:[...]} (crate::ift::inspect_bytes).
 * IFT_ENCODE: Table Keyed encoding over a code point segmentation.
 *   input = 8-byte options header (u8 Brotli quality 0=default, u8 patch format
 *   0=default (2 = Table Keyed partial invalidation; 1 = full), 6 reserved 0),
 *   u32 BE base count, base u32 BE code points, u32 BE segment count, each
 *   segment: u32 BE count + u32 BE code points, then font bytes.
 *   payload = u32 BE manifest length, manifest JSON (initial_font_size,
 *   initial_font_sha256, compatibility_id, initial_codepoint_count,
 *   initial_codepoint_ranges, patch_count, patches:[{url,id_type,id,format,
 *   format_name,compatibility_id,size,sha256,added_codepoint_count,
 *   added_codepoint_ranges,target_codepoint_count}]), u32 BE blob count, then
 *   each blob (u32 BE length + bytes): blob 0 = initial font, blobs 1.. =
 *   patches in manifest order.
 * IFT_APPLY: input = u32 BE patch format (1/2 Table Keyed, 3 Glyph Keyed),
 *   16-byte compatibility ID, u32 BE URL length + UTF-8 patch URL, u32 BE
 *   patch length + patch bytes, then base font bytes; payload = extended sfnt.
 * IFT failures use FONTISAN_E_CONVERT_FAILED with "<ruby class>: <message>". */
#define FONTISAN_OP_IFT_INSPECT 13u
#define FONTISAN_OP_IFT_ENCODE 14u
#define FONTISAN_OP_IFT_APPLY 15u
#define FONTISAN_READ_METADATA 1u
#define FONTISAN_READ_LAZY 2u
#define FONTISAN_AUDIT_VALIDATE 1u
#define FONTISAN_AUDIT_FONTSPECTOR 2u
#define FONTISAN_AUDIT_PROFILE 4u

typedef struct {
  uint32_t magic;
  uint32_t abi_version;
  uint32_t struct_size; /* sizeof the enclosing struct */
  uint32_t reserved;
} fontisan_header;

typedef struct {
  fontisan_header header;
  uint32_t op;
  uint32_t flags;
  const uint8_t *input;
  size_t input_len;
} fontisan_request;

typedef struct {
  int32_t code;
  const uint8_t *message; /* UTF-8, not NUL-terminated */
  size_t message_len;
} fontisan_error_row;

typedef struct {
  fontisan_header header;
  int32_t status;
  fontisan_error_row error;
  const uint8_t *payload;
  size_t payload_len;
  int32_t error_kind; /* FONTISAN_KIND_*; present when header.struct_size >= 72 */
  int32_t reserved;
} fontisan_result;

uint32_t fontisan_abi_version(void);

/* Returns the status. *out always receives a result block (also on error)
 * unless `out` is NULL. Release it with fontisan_result_free; that single
 * call frees every pointer inside it. Never free engine memory otherwise. */
int32_t fontisan_call(const fontisan_request *req, fontisan_result **out);
void fontisan_result_free(fontisan_result *result);

/* ---- Font handles (additive in ABI 3) ----
 *
 * A handle owns one parsed font face (the requested loading mode, lazy flag and
 * collection face index) and caches the parsed font plus the derived read row,
 * outline hashes, glyph map and audit reports. Repeated queries reuse that
 * state instead of reparsing the source; the handle is immutable after open,
 * so concurrent calls on the same handle are safe. The source bytes are copied
 * at open: the caller may free them immediately. Close the handle with
 * fontisan_handle_close only after every call on it has finished. */

typedef struct fontisan_handle fontisan_handle;

typedef struct {
  fontisan_header header;
  const uint8_t *source; /* font bytes; copied into the handle */
  size_t source_len;
  uint32_t face_index;   /* collection face (0 for a single font) */
  uint32_t flags;        /* FONTISAN_HANDLE_METADATA | FONTISAN_HANDLE_LAZY */
} fontisan_handle_options;

#define FONTISAN_HANDLE_METADATA 1u /* mode: :metadata (same value as FONTISAN_READ_METADATA) */
#define FONTISAN_HANDLE_LAZY 2u     /* lazy: true (same value as FONTISAN_READ_LAZY) */

/* Opens a handle. On success *out_handle receives the handle and the status is
 * FONTISAN_OK; on failure *out_handle is NULL. *out_result may be NULL, or
 * receives a result block (filled on failure with the usual error row) that
 * the caller releases with fontisan_result_free. Face index out of range, an
 * unknown flag or an unreadable/unsupported font is reported through that
 * error row. */
int32_t fontisan_handle_open(const fontisan_handle_options *options,
                             fontisan_handle **out_handle,
                             fontisan_result **out_result);

/* Runs one operation on a handle. `req` is a normal fontisan_request (same
 * header validation) whose `op` is one of the stateless op codes, with the
 * input stripped of the font bytes because the handle supplies the source:
 *
 *   FONTISAN_OP_READ:            input empty; flags 0 or the handle's open flags.
 *                                Payload = packed rows with one row, the handle
 *                                face's read document.
 *   FONTISAN_OP_OUTLINE_HASHES:  input empty. Payload = the face's
 *                                {"kind","hashes"} JSON.
 *   FONTISAN_OP_GLYPH_IDS:      input = basename + codepoint list (no font
 *                                bytes). Payload = sorted unique u32 BE glyph ids.
 *   FONTISAN_OP_AUDIT:           input = [profile prefix when AUDIT_PROFILE]
 *                                u32 BE name length, source name (no font bytes);
 *                                flags = FONTISAN_AUDIT_* as on the stateless op.
 *                                Payload = packed rows with one audit report.
 *   FONTISAN_OP_CONVERT:         input = the 16-byte target/source-hint/timestamp
 *                                prefix. Payload = the converted font.
 *   FONTISAN_OP_SUBSET:          input = 16-byte profile/glyph-count prefix +
 *                                glyph ids; flags as on FONTISAN_OP_SUBSET.
 *                                Payload = the subset font.
 *   FONTISAN_OP_INSTANCE:        input = the axis list. Payload = the static
 *                                instance.
 *
 * Read, outlines, glyph_ids and audit use the handle's selected face (face 0 is
 * byte-identical to the stateless ops; pass face 0 for parity with stateless
 * glyph_ids). Convert, subset and instance operate on the source bytes with
 * the same semantics as the stateless ops. Other ops fail with
 * FONTISAN_E_UNKNOWN_OP. Errors use the usual result block and error row.
 * If `out` is NULL the call returns FONTISAN_E_NULL without running;
 * otherwise `*out` receives the result block. */
int32_t fontisan_handle_call(const fontisan_handle *handle,
                             const fontisan_request *req,
                             fontisan_result **out);

/* Frees a handle. NULL is a no-op. Do not call it while another thread is
 * inside fontisan_handle_call on the same handle, and never use it after. */
void fontisan_handle_close(fontisan_handle *handle);

/* ---- Bounded parallel batches (additive in ABI 3) ----
 *
 * Scan or audit a directory with a bounded worker pool. File discovery and
 * row order are identical to the sequential FONTISAN_OP_SCAN /
 * FONTISAN_OP_AUDIT_DIR ops, so the packed-rows payload is byte-identical for
 * every worker count. Panics in an item are caught, the remaining items finish,
 * and the batch fails with the existing FONTISAN_E_PANIC error row naming the
 * first panicking file in path order; argument and I/O failures use the usual
 * error-row model. */

#define FONTISAN_MAX_BATCH_WORKERS 64u
#define FONTISAN_DEFAULT_BATCH_WORKERS 8u

typedef struct {
  fontisan_header header;
  uint32_t op;      /* FONTISAN_OP_SCAN (10) or FONTISAN_OP_AUDIT_DIR (11) */
  uint32_t flags;   /* audit flags for OP_AUDIT_DIR; ignored for OP_SCAN */
  uint32_t workers; /* 0 = default (min(available parallelism, 8)); clipped to 1..64 */
  uint32_t reserved; /* write 0 */
  const uint8_t *input; /* same path (and profile prefix) as the stateless op */
  size_t input_len;
} fontisan_batch_options;

/* Runs the batch. Payload is the same packed rows as the stateless op, in the
 * same deterministic file order; *out receives the result block (release with
 * fontisan_result_free). If `out` is NULL the call returns FONTISAN_E_NULL
 * without running. */
int32_t fontisan_batch(const fontisan_batch_options *options,
                       fontisan_result **out);

/* Additive handle ops (ABI 3): OP_FACE_FACTS (no input), OP_INSTANCE_PSNAME (u32 BE axis count
 * N + N x (tag[4], i32 BE 16.16); no font bytes) and OP_SHAPE_TEXT (shape parameters only; no
 * font length, face index or font bytes). Payloads match the stateless ops. */

#ifdef __cplusplus
}
#endif
#endif
