// Copyright (c) 2026 AOEM SYSTEM TECHNOLOGY
// All rights reserved.
// Author: AOEM SYSTEM TECHNOLOGY

#ifndef AOEM_H
#define AOEM_H

#include <stddef.h>
#include <stdint.h>

#ifdef _WIN32
  #ifdef AOEM_EXPORTS
    #define AOEM_API __declspec(dllexport)
  #else
    #define AOEM_API __declspec(dllimport)
  #endif
#else
  #define AOEM_API
#endif

#ifdef __cplusplus
extern "C" {
#endif

// AOEM FFI surface tiers:
// - Production ABI: stable host-facing process, execution, state, hash, signature,
//   and privacy-native execution entrypoints.
// - Feature ABI: optional advanced capabilities guarded by Cargo features or plugin probes.
// - Internal/experimental ABI: diagnostics, probes, and compatibility shims. These may remain
//   exported for binary compatibility, but they are not default product commitments.
// Use the header and library from the same fixed-source package build. A header
// declaration or ABI version alone does not establish optional/compatibility
// symbol availability in an older library; check actual exports and capabilities.

typedef struct aoem_create_options_v1 {
  uint32_t abi_version;   // must be 1
  uint32_t struct_size;   // sizeof(aoem_create_options_v1)
  uint32_t ingress_workers; // 0 => keep default
  uint32_t flags;         // AOEM_CREATE_FLAG_* bitset
} aoem_create_options_v1;

// Do not construct the context-local semantic graph scheduler or worker set.
// Execution, state, and storage APIs remain available.
#define AOEM_CREATE_FLAG_DISABLE_SEMANTIC_GRAPH_V2 (1u << 0)

// Domain-neutral opaque semantic task. Input and output buffers remain owned
// by the embedding host for the complete synchronous batch call.
typedef struct aoem_semantic_task_v1 {
  const uint8_t* input_ptr;
  size_t input_len;
  uint8_t* output_ptr;
  size_t output_capacity;
  size_t output_len;
  int32_t status;
} aoem_semantic_task_v1;

typedef int32_t (*aoem_semantic_task_callback_v1)(
  const uint8_t* input_ptr,
  size_t input_len,
  uint8_t* output_ptr,
  size_t output_capacity,
  size_t* output_len,
  void* user_data
);

// Domain-neutral opaque input for nonblocking semantic submission. AOEM copies
// input bytes before returning from aoem_submit_semantic_batch_v1.
typedef struct aoem_semantic_input_v1 {
  const uint8_t* input_ptr;
  size_t input_len;
} aoem_semantic_input_v1;

typedef int32_t (*aoem_semantic_input_callback_v1)(
  const uint8_t* input_ptr,
  size_t input_len,
  void* user_data
);

// Domain-neutral continuation emission for nonblocking semantic task graphs.
// The emitted bytes are copied before this function returns. The emit function
// and emit_data are valid only for the duration of the current task callback
// and must never be retained by the host.
typedef int32_t (*aoem_semantic_graph_emit_v1)(
  const uint8_t* input_ptr,
  size_t input_len,
  void* emit_data
);

typedef int32_t (*aoem_semantic_graph_callback_v1)(
  const uint8_t* input_ptr,
  size_t input_len,
  aoem_semantic_graph_emit_v1 emit,
  void* emit_data,
  void* user_data
);

// Domain-neutral fixed-layout semantic graph ABI. AOEM owns scheduling and
// bounded queue/event storage; the host owns opaque context handles and payload
// interpretation. A step is accepted atomically: continuation, emitted task,
// and state event are all accepted, or the unchanged input is retried later.
#define AOEM_SEMANTIC_GRAPH_ABI_V2 2u
#define AOEM_SEMANTIC_GRAPH_ABI_V3 3u
#define AOEM_ATOMIC_WRITE_ABI_V1 1u
#define AOEM_ATOMIC_WRITE_ABI_V2 2u
#define AOEM_STATUS_OK 0
#define AOEM_STATUS_WOULD_BLOCK 1
#define AOEM_ERROR_INVALID_ARGUMENT (-1)
#define AOEM_ERROR_ABI_MISMATCH (-2)
#define AOEM_ERROR_DESCRIPTOR_TOO_LARGE (-3)
#define AOEM_ERROR_EVENT_TOO_LARGE (-4)
#define AOEM_ERROR_ADMISSION_REJECTED (-5)
#define AOEM_ERROR_UNKNOWN_CONTEXT_HANDLE (-6)
#define AOEM_ERROR_STALE_GENERATION_HANDLE (-7)
#define AOEM_ERROR_GRAPH_CANCELLED (-8)
#define AOEM_ERROR_GRAPH_FAULTED (-9)
#define AOEM_ERROR_STATE_WRITE_FAILED (-10)
#define AOEM_ERROR_CALLBACK_PANICKED (-11)
#define AOEM_ERROR_ATOMIC_WRITE_VALUE_TOO_LARGE (-12)
#define AOEM_ERROR_ATOMIC_WRITE_SET_TOO_LARGE (-13)

// Domain-neutral forward column program. Word256 limbs are little-endian.
// Program registration copies and validates all descriptor data. Submission
// copies every input column before returning and begins execution immediately,
// including one-row and partially filled submissions.
#define AOEM_FORWARD_PROGRAM_ABI_V1 1u
#define AOEM_FORWARD_PROGRAM_GPU_ABI_V2 2u
#define AOEM_FORWARD_PROGRAM_GPU_ABI_V3 3u
#define AOEM_FORWARD_PROGRAM_GPU_MAX_RESIDENT_LANES_V3 64u
#define AOEM_FORWARD_ADJACENCY_REQUEST_ABI_V2 2u
// Existing adjacency versions; descriptor versions are not inferred from the
// submit suffix. Submit V9/V10 both still use the V8 descriptor (abi_version=8).
#define AOEM_FORWARD_ADJACENCY_REQUEST_ABI_V3 3u
#define AOEM_FORWARD_ADJACENCY_REQUEST_ABI_V4 4u
#define AOEM_FORWARD_ADJACENCY_REQUEST_ABI_V5 5u
#define AOEM_FORWARD_ADJACENCY_DEFERRED_ABI_V6 6u
#define AOEM_FORWARD_ADJACENCY_DEFERRED_ABI_V7 7u
#define AOEM_FORWARD_ADJACENCY_DEFERRED_ABI_V8 8u
#define AOEM_FORWARD_PROGRAM_GPU_TWO_LANES_V2 1u
#define AOEM_FORWARD_PROGRAM_GPU_SUPPRESS_OFFSET_BINARY_NON_POSITIVE_CALLBACKS_V2 2u
#define AOEM_FORWARD_PROGRAM_GPU_LAYERED_PREFIX_V2 4u
#define AOEM_FORWARD_LAYER_STAGE_TERMINAL_V2 UINT64_C(0x100)
#define AOEM_FORWARD_LAYER_STAGE_CARRY_V2 UINT64_C(0x200)
#define AOEM_FORWARD_ADJACENCY_EXPAND_CYCLIC_ROTATIONS_V3 1u
#define AOEM_FORWARD_ADJACENCY_REQUIRE_UNIQUE_EDGE_ATTRIBUTE_V3 2u
#define AOEM_FORWARD_ADJACENCY_REQUIRE_ALL_EDGES_NONZERO_V5 8u
#define AOEM_FORWARD_ADJACENCY_PRUNE_INELIGIBLE_EDGES_V5 16u
#define AOEM_FORWARD_ADJACENCY_PARALLEL_ROW_CALLBACKS_V5 32u
#define AOEM_FORWARD_ADJACENCY_CLUSTER_PATH_EDGE_ATTRIBUTE_V5 64u
// Pruning flags retain their existing packed-column contracts; see the
// corresponding constants in forward_program_v1.rs. Missing evidence must not
// become a rejection; bounded refinement rejects certified-concave screening.
#define AOEM_FORWARD_ADJACENCY_PRUNE_PATH_PRODUCT_LE_ONE_V5 128u
#define AOEM_FORWARD_ADJACENCY_PRUNE_VARIANT_DOMAIN_DELTA_V5 256u
#define AOEM_FORWARD_ADJACENCY_PRUNE_VARIANT_DOMAIN_CAPPED_DELTA_V5 512u
#define AOEM_FORWARD_ADJACENCY_PRUNE_CERTIFIED_CONCAVE_DOMAIN_DELTA_V5 1024u
// Deferred descriptor flags (separate from request_v3.flags).
#define AOEM_FORWARD_ADJACENCY_GPU_REQUIRED_V6 1u
#define AOEM_FORWARD_ADJACENCY_SEARCH_BUDGET_V10 2u
#define AOEM_FORWARD_ADJACENCY_TERMINAL_OK_V6 0
#define AOEM_FORWARD_ADJACENCY_TERMINAL_PREPARE_FAILED_V6 (-1)
#define AOEM_FORWARD_ADJACENCY_TERMINAL_CANCELLED_V6 (-2)
#define AOEM_FORWARD_ADJACENCY_TERMINAL_REQUEST_INVALID_V6 (-3)
#define AOEM_FORWARD_ADJACENCY_TERMINAL_CAPACITY_V6 (-4)
#define AOEM_FORWARD_ADJACENCY_TERMINAL_GPU_UNAVAILABLE_V6 (-5)
#define AOEM_FORWARD_ADJACENCY_TERMINAL_GPU_EXECUTION_FAILED_V6 (-6)
#define AOEM_FORWARD_ADJACENCY_TERMINAL_SEARCH_BUDGET_V10 (-7)
// Flags in the embedded request_v3.flags of the adaptive V5 request family.
// Capture requires one-pass sampling. It appends (opaque Word256 key, status
// metadata Word256) pairs and a footer to the unchanged row output. Status
// metadata is [uint32 terminal_status_bits, 0, 0, 0]; the footer limbs are
// [MAGIC_V1, 1, pair_count, original_output_word_count]. Status may be inherited
// from a parent layer; no failing instruction, stage or execution origin is given.
#define AOEM_FORWARD_ADJACENCY_ONE_PASS_SAMPLING_V5 4u
#define AOEM_FORWARD_ADJACENCY_CAPTURE_PROBE_STATUSES_V5 2048u
#define AOEM_FORWARD_PROBE_STATUSES_MAGIC_V1 UINT64_C(0x3153544154534250)
// Opt-in extension of ONE_PASS_SAMPLING. Without this flag its original
// single-round sample-count contract is unchanged. With it, exact_scan_span=N
// selects at most N initial keys and at most 2*N total unique executed keys.
// Combining it with PRUNE_CERTIFIED_CONCAVE_DOMAIN_DELTA_V5 is rejected;
// the separately requested certified screen must never be silently skipped.
// Refinement uses strict midpoints beside the best successful tested key; failed
// keys remain tested and never imply monotonic failure or a smaller domain.
// The ordinary output is followed by eight Word256 summary words:
// domain lower, domain upper, active bracket lower, active bracket upper,
// first untested key, last untested key,
// [executed_unique, executed_refinement, stop_reason, flags],
// [BOUNDED_REFINEMENT_MAGIC_V1, 1, 8, ordinary_output_word_count].
// flags: bit0 winner first executed during refinement; bit1 every domain
// integer tested; bit2 valid bracket; bit3 valid domain; bits8..63 gap count.
// The first/last untested keys enclose all gaps, not one contiguous gap.
// No gaps use zero/zero. No best means an invalid zero/zero bracket.
// An invalid domain clears summary words 0..5; valid declared bounds persist.
// stop_reason: 0 continue, 1 total probe budget, 2 shared deadline,
// 3 no strict local midpoint, 4 no successful best, 5 invalid domain,
// 6 cancellation. No stop reason certifies a global objective optimum.
// Optional probe-status pairs/footer follow this summary; their original
// output-word count includes the eight summary words. Unexecuted keys are
// never fabricated as failed probes. No struct size or entry point is added.
#define AOEM_FORWARD_ADJACENCY_BOUNDED_REFINEMENT_V5 4096u
#define AOEM_FORWARD_BOUNDED_REFINEMENT_MAGIC_V1 UINT64_C(0x3156464552444e42)
#define AOEM_FORWARD_OP_LOAD_INPUT_V1 0u
#define AOEM_FORWARD_OP_LOAD_CONSTANT_V1 1u
#define AOEM_FORWARD_OP_MOVE_V1 2u
#define AOEM_FORWARD_OP_ADD_CHECKED_V1 3u
#define AOEM_FORWARD_OP_SUB_CHECKED_V1 4u
#define AOEM_FORWARD_OP_MUL_CHECKED_V1 5u
#define AOEM_FORWARD_OP_DIV_FLOOR_V1 6u
#define AOEM_FORWARD_OP_DIV_CEIL_V1 7u
#define AOEM_FORWARD_OP_MUL_DIV_FLOOR_V1 8u
#define AOEM_FORWARD_OP_MUL_DIV_CEIL_V1 9u
#define AOEM_FORWARD_OP_REMAINDER_V1 10u
#define AOEM_FORWARD_OP_SHIFT_LEFT_V1 11u
#define AOEM_FORWARD_OP_SHIFT_RIGHT_V1 12u
#define AOEM_FORWARD_OP_MIN_V1 13u
#define AOEM_FORWARD_OP_MAX_V1 14u
#define AOEM_FORWARD_OP_EQUAL_V1 15u
#define AOEM_FORWARD_OP_LESS_THAN_V1 16u
#define AOEM_FORWARD_OP_LESS_OR_EQUAL_V1 17u
#define AOEM_FORWARD_OP_GREATER_THAN_V1 18u
#define AOEM_FORWARD_OP_GREATER_OR_EQUAL_V1 19u
#define AOEM_FORWARD_OP_SELECT_V1 20u
#define AOEM_FORWARD_OP_IS_ZERO_V1 21u
#define AOEM_FORWARD_OP_JUMP_IF_ZERO_V1 22u
#define AOEM_FORWARD_OP_JUMP_V1 23u
#define AOEM_FORWARD_OP_TERMINATE_IF_ZERO_V1 24u
#define AOEM_FORWARD_OP_TERMINATE_IF_NON_ZERO_V1 25u
#define AOEM_FORWARD_OP_TERMINATE_SUCCESS_V1 26u
#define AOEM_FORWARD_OP_LOAD_SEGMENT_LENGTH_V1 27u
#define AOEM_FORWARD_OP_LOAD_SEGMENT_VALUE_V1 28u
#define AOEM_FORWARD_OP_TRY_ADD_V1 29u
#define AOEM_FORWARD_OP_TRY_MUL_V1 30u
#define AOEM_FORWARD_OP_DECIMAL18_POW_LOG_EXP_V1 31u
// Begins one non-nested row-local arithmetic recovery region. `dst` receives
// zero on entry or the absolute arithmetic error code on recovery; `aux` is
// the recovery instruction address. Program/index/step errors are never caught.
#define AOEM_FORWARD_OP_TRY_ARITHMETIC_BEGIN_V1 32u
// Closes the active arithmetic recovery region and writes zero to `dst`.
#define AOEM_FORWARD_OP_TRY_ARITHMETIC_END_V1 33u

typedef struct aoem_word256_v1 {
  uint64_t limbs[4];
} aoem_word256_v1;

typedef struct aoem_forward_instruction_v1 {
  uint8_t opcode;
  uint8_t flags;
  uint16_t dst;
  uint16_t lhs;
  uint16_t rhs;
  uint16_t aux;
} aoem_forward_instruction_v1;

typedef struct aoem_forward_program_descriptor_v1 {
  uint16_t abi_version;
  uint16_t flags;
  uint32_t register_count;
  uint32_t input_count;
  uint32_t output_count;
  uint32_t instruction_count;
  uint32_t constant_count;
  // Hard per-row instruction budget. It must cover the straight-line program;
  // backward jumps remain row-local and fail only that row when exhausted.
  uint32_t max_steps_per_row;
  const aoem_forward_instruction_v1* instructions_ptr;
  const aoem_word256_v1* constants_ptr;
  const uint16_t* output_registers_ptr;
} aoem_forward_program_descriptor_v1;

// Registers one exact Word256 program together with process-resident GPU
// capacity. Success means the device, shader, pipeline and reusable buffers
// are ready before any submission can reference the returned program id.
typedef struct aoem_forward_program_gpu_descriptor_v2 {
  aoem_forward_program_descriptor_v1 program_v1;
  uint16_t abi_version;
  uint16_t flags;
  uint32_t maximum_rows;
  uint32_t maximum_objective_segments;
  uint32_t maximum_segment_values;
  uint32_t objective_output_index;
} aoem_forward_program_gpu_descriptor_v2;

// V3 replaces the fixed one/two-lane V2 flag with an explicit bounded
// process-resident GPU dispatch capacity. `reserved` must be zero.
typedef struct aoem_forward_program_gpu_descriptor_v3 {
  aoem_forward_program_descriptor_v1 program_v1;
  uint16_t abi_version;
  uint16_t flags;
  uint32_t maximum_rows;
  uint32_t maximum_objective_segments;
  uint32_t maximum_segment_values;
  uint32_t objective_output_index;
  uint32_t resident_lane_count;
  uint32_t reserved;
} aoem_forward_program_gpu_descriptor_v3;

typedef struct aoem_forward_column_v1 {
  const aoem_word256_v1* values_ptr;
  uint32_t value_count;
  uint32_t reserved;
} aoem_forward_column_v1;

typedef struct aoem_forward_segmented_column_v1 {
  const uint32_t* offsets_ptr;
  const aoem_word256_v1* values_ptr;
  uint32_t value_count;
  uint32_t reserved;
} aoem_forward_segmented_column_v1;

typedef struct aoem_forward_submit_v1 {
  uint16_t abi_version;
  uint16_t flags;
  uint64_t program_id;
  uint32_t row_count;
  uint32_t input_count;
  const aoem_forward_column_v1* columns_ptr;
} aoem_forward_submit_v1;

// Immutable resident CSR adjacency generation. Registration copies topology
// and edge attributes once; hot submissions refer to the returned id.
typedef struct aoem_forward_adjacency_descriptor_v1 {
  uint16_t abi_version;
  uint16_t flags;
  uint32_t node_count;
  uint32_t edge_count;
  uint32_t edge_attribute_count;
  uint32_t edge_segmented_attribute_count;
  uint32_t reserved;
  const uint32_t* node_offsets_ptr;
  const uint32_t* edge_targets_ptr;
  const uint64_t* edge_ids_ptr;
  const aoem_forward_column_v1* edge_attribute_columns_ptr;
  const aoem_forward_segmented_column_v1* edge_segmented_attribute_columns_ptr;
} aoem_forward_adjacency_descriptor_v1;

// Compact hot submission over a registered adjacency generation. AOEM
// enumerates simple closed paths from directed seed edge ordinals and streams
// them directly into the registered program. Submission values occupy the
// first inputs and are broadcast to every generated row. The next input is
// path length. Each max_depth slot contains edge id followed by the
// generation's edge attributes; unused slots are zero. Lane width never
// truncates total paths.
typedef struct aoem_forward_adjacency_request_v1 {
  uint16_t abi_version;
  uint16_t flags;
  uint64_t program_id;
  uint64_t adjacency_id;
  uint32_t seed_count;
  uint16_t min_depth;
  uint16_t max_depth;
  uint32_t submission_value_count;
  uint32_t reserved;
  const uint32_t* seed_edge_ordinals_ptr;
  const aoem_word256_v1* submission_values_ptr;
} aoem_forward_adjacency_request_v1;

// Sparse immutable-row replacement for one hot V2 submission. Counts must
// exactly match the resident adjacency generation. AOEM copies all values.
typedef struct aoem_forward_adjacency_edge_override_v2 {
  uint32_t edge_ordinal;
  uint32_t scalar_value_count;
  uint32_t segmented_value_count;
  uint32_t reserved;
  const aoem_word256_v1* scalar_values_ptr;
  const aoem_forward_column_v1* segmented_values_ptr;
} aoem_forward_adjacency_edge_override_v2;

typedef struct aoem_forward_adjacency_request_v2 {
  uint16_t abi_version;
  uint16_t flags;
  uint64_t program_id;
  uint64_t adjacency_id;
  uint32_t seed_count;
  uint16_t min_depth;
  uint16_t max_depth;
  uint32_t submission_value_count;
  uint32_t override_count;
  const uint32_t* seed_edge_ordinals_ptr;
  const aoem_word256_v1* submission_values_ptr;
  const aoem_forward_adjacency_edge_override_v2* overrides_ptr;
} aoem_forward_adjacency_request_v2;

// Existing versioned adjacency contracts, declared here to match the exported
// Rust ABI. Their product tier and actual package availability remain separate
// from these source declarations. No new executor or authorization is added.
// V3 input order: shared submission values, variant id, variant values, path
// length, then edge slots. Variant values form a row-major count*width matrix.
typedef struct aoem_forward_adjacency_request_v3 {
  uint16_t abi_version;
  uint16_t flags;
  uint64_t program_id;
  uint64_t adjacency_id;
  uint32_t seed_count;
  uint16_t min_depth;
  uint16_t max_depth;
  uint32_t submission_value_count;
  uint32_t override_count;
  uint32_t variant_count;
  uint32_t variant_value_count;
  // UINT32_MAX applies every variant; otherwise selects the scalar edge column.
  uint32_t variant_match_edge_attribute_index;
  // Unique-edge column, or packed high predicate / low unique column with V5
  // all-edges-nonzero. Other packed-column flags keep their source contracts.
  uint32_t reserved;
  const uint32_t* seed_edge_ordinals_ptr;
  const aoem_word256_v1* submission_values_ptr;
  const aoem_forward_adjacency_edge_override_v2* overrides_ptr;
  const uint64_t* variant_ids_ptr;
  const aoem_word256_v1* variant_keys_ptr;
  const aoem_word256_v1* variant_values_ptr;
} aoem_forward_adjacency_request_v3;

// request_v3.abi_version=4. Emits each path's maximum unsigned Word256
// objective; equal objectives select the smallest variant id. Completion
// counts still describe all executed variant rows. reserved must be zero.
typedef struct aoem_forward_adjacency_request_v4 {
  aoem_forward_adjacency_request_v3 request_v3;
  uint32_t objective_output_index;
  uint32_t reserved;
} aoem_forward_adjacency_request_v4;

// request_v3.abi_version=5. Callback output is the winning program output
// followed by eleven words: best probe, effective upper, baseline probe/two
// evidence values, lower probe/two evidence values, upper probe/two evidence
// values. Zero neighbor probe means absent. Optional summaries follow these.
typedef struct aoem_forward_adjacency_request_v5 {
  aoem_forward_adjacency_request_v3 request_v3;
  uint32_t probe_variant_value_index;
  uint32_t lower_bound_variant_value_index;
  uint32_t upper_bound_variant_value_index;
  uint32_t upper_bound_first_edge_attribute_index; // UINT32_MAX disables clamp.
  uint32_t baseline_first_edge_attribute_index; // UINT32_MAX uses lower bound.
  uint32_t objective_output_index;
  uint32_t evidence_output_index_0;
  uint32_t evidence_output_index_1;
  // Exact inclusive scan width, or initial one-pass sample budget. Bounded
  // refinement permits at most twice this many unique executed keys.
  uint32_t exact_scan_span;
} aoem_forward_adjacency_request_v5;

// Submit V6/V7 use this layout with abi_version=6/7 respectively.
typedef struct aoem_forward_adjacency_deferred_v6 {
  uint16_t abi_version;
  uint16_t flags;
  uint32_t reserved; // Zero.
} aoem_forward_adjacency_deferred_v6;

// Submit V8/V9/V10 all use abi_version=8 and require GPU_REQUIRED_V6.
// V8/V9 require reserved=0. V10 permits SEARCH_BUDGET_V10 with a nonzero
// millisecond budget in reserved; without that flag reserved must be zero.
typedef struct aoem_forward_adjacency_deferred_v8 {
  uint16_t abi_version;
  uint16_t flags;
  uint32_t reserved;
  uint64_t program_id;
} aoem_forward_adjacency_deferred_v8;

typedef struct aoem_forward_adjacency_metrics_v7 {
  uint64_t objective_count;
  uint64_t dispatch_count;
  uint64_t expansion_ns;
  uint64_t input_pack_ns;
  uint64_t device_execute_ns;
  uint64_t result_reduce_ns;
  uint64_t host_callback_ns;
  uint64_t execution_ns;
} aoem_forward_adjacency_metrics_v7;

typedef struct aoem_forward_adjacency_metrics_v8 {
  aoem_forward_adjacency_metrics_v7 v7;
  uint64_t positive_at_or_below_delta_threshold_count;
} aoem_forward_adjacency_metrics_v8;

// Ratios are millionths of each opaque caller-provided delta threshold.
typedef struct aoem_forward_adjacency_metrics_v9 {
  aoem_forward_adjacency_metrics_v8 v8;
  uint64_t threshold_ratio_le_250000_count;
  uint64_t threshold_ratio_250001_to_500000_count;
  uint64_t threshold_ratio_500001_to_750000_count;
  uint64_t threshold_ratio_750001_to_1000000_count;
  uint64_t threshold_ratio_max_ppm;
} aoem_forward_adjacency_metrics_v9;

typedef void (*aoem_forward_row_callback_v1)(
  uint64_t submission_id,
  uint32_t row_index,
  int32_t status,
  const aoem_word256_v1* outputs_ptr,
  uint32_t output_count,
  void* user_data
);

typedef void (*aoem_forward_completion_callback_v1)(
  uint64_t submission_id,
  uint32_t row_count,
  uint32_t succeeded,
  uint32_t failed,
  void* user_data
);

typedef void (*aoem_forward_adjacency_row_callback_v1)(
  uint64_t submission_id,
  uint64_t row_index,
  int32_t status,
  const uint64_t* path_edge_ids_ptr,
  uint16_t path_length,
  const aoem_word256_v1* outputs_ptr,
  uint32_t output_count,
  void* user_data
);

typedef void (*aoem_forward_adjacency_completion_callback_v1)(
  uint64_t submission_id,
  uint64_t row_count,
  uint64_t succeeded,
  uint64_t failed,
  void* user_data
);

typedef void (*aoem_forward_adjacency_row_callback_v3)(
  uint64_t submission_id,
  uint64_t row_index,
  uint64_t variant_id,
  int32_t status,
  const uint64_t* path_edge_ids_ptr,
  uint16_t path_length,
  const aoem_word256_v1* outputs_ptr,
  uint32_t output_count,
  void* user_data
);
typedef aoem_forward_adjacency_row_callback_v3 aoem_forward_adjacency_row_callback_v4;
typedef aoem_forward_adjacency_row_callback_v3 aoem_forward_adjacency_row_callback_v5;
typedef aoem_forward_adjacency_row_callback_v3 aoem_forward_adjacency_row_callback_v6;

// Return 0 after filling the complete V5 request. Its pointed arrays must
// outlive this callback and remain valid until terminal completion: AOEM copies
// them after prepare returns. Returning an error terminates this lifecycle.
typedef int32_t (*aoem_forward_adjacency_prepare_callback_v6)(
  uint64_t submission_id,
  aoem_forward_adjacency_request_v5* request_out,
  void* user_data
);
typedef void (*aoem_forward_adjacency_completion_callback_v6)(
  uint64_t submission_id, uint64_t row_count, uint64_t succeeded, uint64_t failed,
  int32_t terminal_status, void* user_data
);
typedef void (*aoem_forward_adjacency_completion_callback_v7)(
  uint64_t submission_id, uint64_t row_count, uint64_t succeeded, uint64_t failed,
  int32_t terminal_status, const aoem_forward_adjacency_metrics_v7* metrics,
  void* user_data
);
typedef void (*aoem_forward_adjacency_completion_callback_v8)(
  uint64_t submission_id, uint64_t row_count, uint64_t succeeded, uint64_t failed,
  int32_t terminal_status, const aoem_forward_adjacency_metrics_v8* metrics,
  void* user_data
);
typedef void (*aoem_forward_adjacency_completion_callback_v9)(
  uint64_t submission_id, uint64_t row_count, uint64_t succeeded, uint64_t failed,
  int32_t terminal_status, const aoem_forward_adjacency_metrics_v9* metrics,
  void* user_data
);

#define AOEM_STEP_HAS_CONTINUATION (1u << 0)
#define AOEM_STEP_HAS_EMITTED_TASK (1u << 1)
#define AOEM_STEP_HAS_EVENT (1u << 2)
#define AOEM_STEP_HAS_ATOMIC_WRITE_SET (1u << 3)
#define AOEM_ATOMIC_WRITE_PUT_V1 1u
#define AOEM_ATOMIC_WRITE_DELETE_V1 2u
#define AOEM_ATOMIC_WRITE_PUT_BORROWED_V2 3u
#define AOEM_ATOMIC_WRITE_BORROWED_DESCRIPTOR_SIZE_V2 16u
#define AOEM_ATOMIC_WRITE_BORROWED_VALUE_CAPACITY_V2 65535u
#define AOEM_ATOMIC_WRITE_TOTAL_VALUE_CAPACITY_V2 262140u
#define AOEM_GRAPH_HAS_ADMISSION_WRITE_SET_V3 (1u << 0)

typedef struct aoem_task_descriptor_v2 {
  uint16_t abi_version;
  uint16_t task_kind;
  uint16_t payload_len;
  uint8_t priority;
  uint8_t flags;
  uint64_t graph_id;
  uint64_t task_id;
  uint64_t context_handle;
  uint64_t sequence;
  uint8_t payload[88];
} aoem_task_descriptor_v2;

typedef struct aoem_state_event_v2 {
  uint16_t abi_version;
  uint16_t event_kind;
  uint16_t payload_len;
  uint16_t flags;
  uint64_t graph_id;
  uint64_t task_id;
  uint64_t context_handle;
  uint64_t sequence;
  uint8_t payload[216];
} aoem_state_event_v2;

typedef struct aoem_task_step_output_v2 {
  uint32_t flags;
  uint32_t reserved;
  aoem_task_descriptor_v2 continuation;
  aoem_task_descriptor_v2 emitted_task;
  aoem_state_event_v2 event;
} aoem_task_step_output_v2;

typedef struct aoem_graph_submit_options_v2 {
  uint16_t abi_version;
  uint16_t flags;
  uint32_t max_queued_tasks;
  uint32_t event_capacity;
  uint64_t initial_event_sequence;
} aoem_graph_submit_options_v2;

typedef struct aoem_graph_completion_v2 {
  uint16_t abi_version;
  uint16_t reserved;
  int32_t status;
  uint64_t graph_id;
  uint64_t processed;
  uint64_t succeeded;
  uint64_t failed;
  uint64_t would_block_retries;
  uint64_t peak_queued_tasks;
} aoem_graph_completion_v2;

typedef int32_t (*aoem_task_execute_callback_v2)(
  const aoem_task_descriptor_v2* descriptor,
  aoem_task_step_output_v2* output,
  void* user_data
);
typedef int32_t (*aoem_context_retain_callback_v2)(
  uint64_t context_handle,
  void* user_data
);
typedef int32_t (*aoem_context_release_callback_v2)(
  uint64_t context_handle,
  void* user_data
);
typedef int32_t (*aoem_state_event_callback_v2)(
  const aoem_state_event_v2* event,
  void* user_data
);
typedef void (*aoem_graph_completion_callback_v2)(
  const aoem_graph_completion_v2* completion,
  void* user_data
);

typedef struct aoem_graph_callbacks_v2 {
  aoem_task_execute_callback_v2 execute;
  aoem_context_retain_callback_v2 retain_context;
  aoem_context_release_callback_v2 release_context;
  aoem_state_event_callback_v2 state_event;
  aoem_graph_completion_callback_v2 completion;
  void* user_data;
} aoem_graph_callbacks_v2;

typedef struct aoem_atomic_write_record_v1 {
  uint8_t kind;
  uint8_t reserved[3];
  uint16_t key_len;
  uint16_t value_len;
  uint8_t key[96];
  uint8_t value[512];
} aoem_atomic_write_record_v1;

typedef struct aoem_atomic_write_set_v1 {
  uint16_t abi_version;
  uint16_t write_count;
  uint32_t reserved;
  uint64_t stream_id;
  // Completion-correlation identity; unique among in-flight sets in this stream.
  uint64_t sequence;
  aoem_atomic_write_record_v1 writes[4];
} aoem_atomic_write_set_v1;

typedef void (*aoem_atomic_write_completion_callback_v1)(
  uint64_t stream_id,
  uint64_t sequence,
  int32_t status,
  void* user_data
);

typedef struct aoem_task_step_output_v3 {
  uint32_t flags;
  uint32_t reserved;
  aoem_task_descriptor_v2 continuation;
  aoem_task_descriptor_v2 emitted_task;
  aoem_state_event_v2 event;
  aoem_atomic_write_set_v1 atomic_write_set;
} aoem_task_step_output_v3;

typedef struct aoem_graph_submit_options_v3 {
  uint16_t abi_version;
  uint16_t flags;
  uint32_t max_queued_tasks;
  uint32_t event_capacity;
  uint64_t initial_event_sequence;
  aoem_atomic_write_set_v1 admission_write_set;
} aoem_graph_submit_options_v3;

typedef int32_t (*aoem_task_execute_callback_v3)(
  const aoem_task_descriptor_v2* descriptor,
  aoem_task_step_output_v3* output,
  void* user_data
);
typedef int32_t (*aoem_graph_completion_write_callback_v3)(
  const aoem_graph_completion_v2* completion,
  aoem_atomic_write_set_v1* output,
  void* user_data
);

typedef struct aoem_graph_callbacks_v3 {
  aoem_task_execute_callback_v3 execute;
  aoem_context_retain_callback_v2 retain_context;
  aoem_context_release_callback_v2 release_context;
  aoem_state_event_callback_v2 state_event;
  aoem_graph_completion_write_callback_v3 completion_write;
  aoem_graph_completion_callback_v2 completion;
  void* user_data;
} aoem_graph_callbacks_v3;

#if defined(__cplusplus)
static_assert(sizeof(aoem_task_descriptor_v2) == 128, "AOEM V2 task descriptor ABI");
static_assert(sizeof(aoem_state_event_v2) == 256, "AOEM V2 state event ABI");
static_assert(sizeof(aoem_task_step_output_v2) == 520, "AOEM V2 step output ABI");
static_assert(sizeof(aoem_atomic_write_record_v1) == 616, "AOEM atomic write record ABI");
static_assert(sizeof(aoem_atomic_write_set_v1) == 2488, "AOEM atomic write set ABI");
static_assert(sizeof(aoem_task_step_output_v3) == 3008, "AOEM V3 step output ABI");
static_assert(sizeof(aoem_graph_submit_options_v3) == 2512, "AOEM V3 submit options ABI");
#elif defined(__STDC_VERSION__) && __STDC_VERSION__ >= 201112L
_Static_assert(sizeof(aoem_task_descriptor_v2) == 128, "AOEM V2 task descriptor ABI");
_Static_assert(sizeof(aoem_state_event_v2) == 256, "AOEM V2 state event ABI");
_Static_assert(sizeof(aoem_task_step_output_v2) == 520, "AOEM V2 step output ABI");
_Static_assert(sizeof(aoem_atomic_write_record_v1) == 616, "AOEM atomic write record ABI");
_Static_assert(sizeof(aoem_atomic_write_set_v1) == 2488, "AOEM atomic write set ABI");
_Static_assert(sizeof(aoem_task_step_output_v3) == 3008, "AOEM V3 step output ABI");
_Static_assert(sizeof(aoem_graph_submit_options_v3) == 2512, "AOEM V3 submit options ABI");
#endif

typedef struct aoem_op_v2 {
  uint8_t opcode;         // 1=read,2=write,3=add_i64,4=inc_i64
  uint8_t flags;          // reserved
  uint16_t reserved;      // reserved
  const uint8_t* key_ptr;
  uint32_t key_len;
  const uint8_t* value_ptr;
  uint32_t value_len;
  int64_t delta;
  uint64_t expect_version; // UINT64_MAX means None
  uint64_t plan_id;        // 0 => auto
} aoem_op_v2;

typedef struct aoem_exec_v2_result {
  uint32_t processed;
  uint32_t success;
  uint32_t failed_index;  // UINT32_MAX means none
  uint64_t total_writes;
} aoem_exec_v2_result;

typedef void (*aoem_semantic_completion_callback_v1)(
  const aoem_exec_v2_result* result,
  void* user_data
);

typedef struct aoem_primitive_result_v1 {
  uint32_t primitive;    // echo input primitive kind
  uint32_t backend_kind; // 1=spirv-vulkan, 2=cuda
  uint32_t stage_count;
  uint32_t values_len;
  uint32_t indices_len;
  uint64_t output_hash;
} aoem_primitive_result_v1;

// Production ABI: process and bundle identity.
AOEM_API uint32_t aoem_abi_version(void);
AOEM_API const char* aoem_version_string(void);
// Process-level one-time warmup entry.
// Call once at process startup to pre-resolve capabilities and optional sidecar plugins.
AOEM_API int32_t aoem_global_init(void);
// Production ABI: capability introspection. Capability booleans report compiled/probed
// availability; they do not mean every exported symbol is part of the default Production ABI.
AOEM_API const char* aoem_capabilities_json(void);
// Persist delegation (runtime plugin model):
// - If AOEM_PERSISTENCE_PATH is set and non-empty, core AOEM FFI will
//   attempt to load a persist sidecar plugin (e.g. aoem_ffi_persist).
// - Optional backend selector:
//   AOEM_FFI_PERSIST_BACKEND=rocksdb|none   (default: rocksdb)
// - Optional plugin discovery env:
//   AOEM_FFI_PERSIST_PLUGIN=<absolute or relative plugin path>
//   AOEM_FFI_PERSIST_PLUGIN_DIR=<directory containing plugin binary>
// - If plugin load/probe fails, AOEM degrades to local in-memory path.
// WASM runtime delegation (runtime plugin model):
// - AOEM_FFI_WASM_RUNTIME=wasmtime   (default: none)
// - Optional plugin discovery env:
//   AOEM_FFI_WASM_PLUGIN=<absolute or relative plugin path>
//   AOEM_FFI_WASM_PLUGIN_DIR=<directory containing plugin binary>
// - If plugin load/probe fails, AOEM degrades to local runtime path.
// zkVM delegation (runtime plugin model):
// - AOEM_FFI_ZKVM_MODE=executor      (default: none)
// - Optional plugin discovery env:
//   AOEM_FFI_ZKVM_PLUGIN=<absolute or relative plugin path>
//   AOEM_FFI_ZKVM_PLUGIN_DIR=<directory containing plugin binary>
// - If plugin load/probe fails, aoem_zkvm_* returns capability-not-built semantics.
// ML-DSA delegation (runtime plugin model):
// - AOEM_FFI_MLDSA_MODE=enabled      (default: none)
// - Optional plugin discovery env:
//   AOEM_FFI_MLDSA_PLUGIN=<absolute or relative plugin path>
//   AOEM_FFI_MLDSA_PLUGIN_DIR=<directory containing plugin binary>
// - If plugin load/probe fails, aoem_mldsa_* returns capability-not-built semantics.
// Feature ABI: zkVM optional capability probe.
AOEM_API uint32_t aoem_zkvm_supported(void);
// Feature ABI: generic zkVM prove+verify entry.
// backend values:
//   0 = auto
//   1 = trace
//   2 = risc0
//   3 = sp1
//   4 = halo2 (feature-gated PoC)
// Witness payload contract:
// - trace/risc0 path: 20 bytes {a0:u64, a1:u64, rounds:u32} (little-endian)
//                     legacy 16 bytes {a0:u64, a1:u64} defaults rounds=10
// - sp1 path: raw witness bytes passed to SP1 stdin
// - halo2 path: HALO2_WITNESS_V1 wire
//   magic "AH2W0001" + blob_count:u32 + repeated{blob_len:u32 + blob_bytes}
// Program payload contract:
// - trace/risc0 path: ignored (can be null/0)
// - sp1 path: required guest ELF bytes
// - halo2 path: HALO2_PROGRAM_V1 wire
//   magic "AH2P0001" + k:u32 + max_proofs:u32
// return code:
//  0 = call succeeded (out_verified is 0/1)
// -2 = invalid argument / malformed witness
// -4 = prove or verify execution error
// -5 = capability not built / backend unavailable on current build/platform
AOEM_API int32_t aoem_zkvm_prove_verify_v1(
  uint32_t backend,
  const uint8_t* program_ptr,
  size_t program_len,
  const uint8_t* witness_ptr,
  size_t witness_len,
  uint32_t* out_verified
);
// Portable RISC0 C ABI v1, receipt envelope AORCP002; not a trace or business proof.
// image_id points to 8 host-endian u32 RISC0 image-ID words, pinned by the host.
// All input regions must remain readable and not overlap writable output slots.
// Program: 1..64 MiB; serialized stdin, receipt, expected journal: at most 16 MiB.
// Null byte pointers are allowed only for zero lengths. Empty journal is exact,
// never a wildcard. Receipt does not supply trusted program/output pins.
// Prove is trusted local work; caller must isolate/budget arbitrary guest execution.
// Output slots are reset on failure; success allocates a receipt freed by aoem_free.
// RISC0 2.3.2 combined user+kernel program (not a bare ELF); receipt is AORCP002.
// Old AORCP001 receipts are rejected. Function signatures/ownership are unchanged.
// Built-in supported Linux risc0 or a compatible configured zkVM sidecar; no trace fallback.
// Returns 0 on success, -2 invalid arguments/bounds, -4 proof/verification error,
// -5 unavailable. Fake development receipts are rejected.
AOEM_API int32_t aoem_risc0_prove_v1(
  const uint8_t* elf, size_t elf_len,
  const uint8_t* input, size_t input_len,
  const uint32_t* image_id, uint8_t** out_receipt, size_t* out_receipt_len
);
AOEM_API int32_t aoem_risc0_verify_v1(
  const uint8_t* receipt, size_t receipt_len, const uint32_t* image_id,
  const uint8_t* expected_journal, size_t expected_journal_len
);

// Internal/diagnostic ABI: minimal host-side zkVM prove+verify roundtrip probe (Trace/Fibonacci).
// return code:
//  1 = prove+verify succeeded
//  0 = verify returned false
// -2 = prove failed
// -3 = verify error
// -5 = capability not built (zkvm-executor feature disabled)
AOEM_API int32_t aoem_zkvm_trace_fib_prove_verify(
  uint32_t rounds,
  uint64_t witness_a,
  uint64_t witness_b
);
// Feature ABI: ML-DSA optional capability.
// level values: 44 (ML-DSA-44), 65 (ML-DSA-65), 87 (ML-DSA-87).
// legacy aliases 2/3/5 are also accepted by the Rust implementation.
// Message contract for sign/verify/auto/batch: FIPS 204 internal M' bytes.
// AOEM does not add a context prefix or prehash the supplied message.
// For external pure ML-DSA the caller supplies 0x00 || context_length:u8 ||
// context || message, exactly once (context length <= 255).
// Expanded secret-key lengths are 2560/4032/4896 bytes. Qualify the loaded
// runtime against final FIPS 204 vectors before use: older shipped builds
// contain pre-standard Dilithium behavior at levels 65/87. Never silently
// downgrade or treat draft-era material as final-standard credentials.
AOEM_API uint32_t aoem_mldsa_supported(void);
AOEM_API uint32_t aoem_mldsa_pubkey_size(uint32_t level);
AOEM_API uint32_t aoem_mldsa_signature_size(uint32_t level);
AOEM_API uint32_t aoem_mldsa_secret_key_size(uint32_t level);
// return code:
//  0 = call succeeded
// -2 = invalid argument
// -4 = keygen error
// -5 = capability not built (mldsa feature disabled)
// output memory is allocated by AOEM and must be released with aoem_free.
AOEM_API int32_t aoem_mldsa_keygen_v1(
  uint32_t level,
  uint8_t** out_pubkey_ptr,
  size_t* out_pubkey_len,
  uint8_t** out_secret_key_ptr,
  size_t* out_secret_key_len
);
// return code:
//  0 = call succeeded
// -2 = invalid argument
// -4 = sign input/format error
// -5 = capability not built (mldsa feature disabled)
// output memory is allocated by AOEM and must be released with aoem_free.
AOEM_API int32_t aoem_mldsa_sign_v1(
  uint32_t level,
  const uint8_t* secret_key_ptr,
  size_t secret_key_len,
  const uint8_t* message_ptr,
  size_t message_len,
  uint8_t** out_signature_ptr,
  size_t* out_signature_len
);
// return code:
//  0 = call succeeded (out_valid is 0/1)
// -2 = invalid argument
// -4 = verify input/format error
// -5 = capability not built (mldsa feature disabled)
AOEM_API int32_t aoem_mldsa_verify(
  uint32_t level,
  const uint8_t* pubkey_ptr,
  size_t pubkey_len,
  const uint8_t* message_ptr,
  size_t message_len,
  const uint8_t* signature_ptr,
  size_t signature_len,
  uint32_t* out_valid
);
AOEM_API int32_t aoem_mldsa_verify_auto(
  const uint8_t* pubkey_ptr,
  size_t pubkey_len,
  const uint8_t* message_ptr,
  size_t message_len,
  const uint8_t* signature_ptr,
  size_t signature_len,
  uint32_t* out_valid
);
typedef struct aoem_mldsa_verify_item_v1 {
  // 0 => auto-detect by pubkey length; otherwise 44/65/87 (legacy 2/3/5 accepted).
  uint32_t level;
  const uint8_t* pubkey_ptr;
  size_t pubkey_len;
  const uint8_t* message_ptr;
  size_t message_len;
  const uint8_t* signature_ptr;
  size_t signature_len;
} aoem_mldsa_verify_item_v1;
// Batch ML-DSA verify.
// - out_results is a byte array with length=item_count; each byte is 0/1.
// - output memory is allocated by AOEM and must be released with aoem_free.
// return code:
//  0 = call succeeded
// -2 = invalid argument
// -4 = verify input/format error
// -5 = capability not built (mldsa feature disabled and plugin unavailable)
AOEM_API int32_t aoem_mldsa_verify_batch_v1(
  const aoem_mldsa_verify_item_v1* items_ptr,
  size_t item_count,
  uint8_t** out_results_ptr,
  size_t* out_results_len,
  uint32_t* out_valid_count
);
// Production ABI: classic crypto/hash ABI (host-oriented, binary-safe).
// Hash outputs are fixed 32 bytes.
// return code:
//  0 = call succeeded
// -2 = invalid argument
AOEM_API int32_t aoem_sha256_v1(
  const uint8_t* data_ptr,
  size_t data_len,
  uint8_t* out_hash32
);
AOEM_API int32_t aoem_keccak256_v1(
  const uint8_t* data_ptr,
  size_t data_len,
  uint8_t* out_hash32
);
AOEM_API int32_t aoem_blake3_256_v1(
  const uint8_t* data_ptr,
  size_t data_len,
  uint8_t* out_hash32
);
// Production ABI: Ed25519 verify.
// return code:
//  0 = call succeeded (out_valid is 0/1)
// -2 = invalid argument
// -4 = verify input/format error
AOEM_API int32_t aoem_ed25519_verify_v1(
  const uint8_t* pubkey_ptr,
  size_t pubkey_len,
  const uint8_t* message_ptr,
  size_t message_len,
  const uint8_t* signature_ptr,
  size_t signature_len,
  uint32_t* out_valid
);
typedef struct aoem_ed25519_verify_item_v1 {
  const uint8_t* pubkey_ptr;
  size_t pubkey_len;
  const uint8_t* message_ptr;
  size_t message_len;
  const uint8_t* signature_ptr;
  size_t signature_len;
} aoem_ed25519_verify_item_v1;
// Production ABI: batch Ed25519 verify.
// - out_results is a byte array with length=item_count; each byte is 0/1.
// - output memory is allocated by AOEM and must be released with aoem_free.
// return code:
//  0 = call succeeded
// -2 = invalid argument
// -4 = verify input/format error
AOEM_API int32_t aoem_ed25519_verify_batch_v1(
  const aoem_ed25519_verify_item_v1* items_ptr,
  size_t item_count,
  uint8_t** out_results_ptr,
  size_t* out_results_len,
  uint32_t* out_valid_count
);
// Production ABI: secp256k1 verify/recover.
// Signature format: 65 bytes [r(32)||s(32)||v(1)], where v in {0,1,27,28}.
// message32 is 32 bytes.
// return code:
//  0 = call succeeded (out_valid is 0/1 for verify APIs)
// -2 = invalid argument
// -4 = verify/recover input or decode error
AOEM_API int32_t aoem_secp256k1_verify_v1(
  const uint8_t* message32_ptr,
  size_t message32_len,
  const uint8_t* signature65_ptr,
  size_t signature65_len,
  const uint8_t* pubkey_ptr,
  size_t pubkey_len,
  uint32_t* out_valid
);
// Output pubkey is SEC1 uncompressed 65-byte form.
// output memory is allocated by AOEM and must be released with aoem_free.
AOEM_API int32_t aoem_secp256k1_recover_pubkey_v1(
  const uint8_t* message32_ptr,
  size_t message32_len,
  const uint8_t* signature65_ptr,
  size_t signature65_len,
  uint8_t** out_pubkey_ptr,
  size_t* out_pubkey_len
);
// Production ABI: verify-only ECDSA prehash host entrypoints.
// These APIs verify public inputs only. They do not sign, recover, store keys,
// accept private key material, manage nonces, or apply wallet/chain semantics.
// q is SEC1 compressed or uncompressed public key bytes.
// z, r, and s are each exactly 32 bytes. The caller hashes the message before
// calling this ABI.
// return code:
//  0 = parsed and verification decision written to out_ok
// -1 = null pointer or empty required pointer input
// -2 = invalid z/r/s length
// -3 = public key or signature parse failure
// out_ok:
//  1 = signature verified
//  0 = signature did not verify or call failed before success
AOEM_API int32_t aoem_ffi_secp256k1_verify(
  const uint8_t* q_ptr,
  size_t q_len,
  const uint8_t* z_ptr,
  size_t z_len,
  const uint8_t* r_ptr,
  size_t r_len,
  const uint8_t* s_ptr,
  size_t s_len,
  uint8_t* out_ok
);
AOEM_API int32_t aoem_ffi_p256_verify(
  const uint8_t* q_ptr,
  size_t q_len,
  const uint8_t* z_ptr,
  size_t z_len,
  const uint8_t* r_ptr,
  size_t r_len,
  const uint8_t* s_ptr,
  size_t s_len,
  uint8_t* out_ok
);
// Feature ABI: ring-signature verification (Web30-compatible payload).
// signature_json payload schema:
// {
//   "ring_members": [[u8;32], ...],
//   "key_image": [u8;32],
//   "c": [[u8;32], ...],   // c[0] is used as initial challenge
//   "r": [[u8;32], ...]    // response scalars
// }
// message is bound with amount (u128 little-endian) before verification.
// return code:
//  0 = call succeeded (out_valid is 0/1)
// -2 = invalid argument
// -4 = decode/verify error
AOEM_API uint32_t aoem_ring_signature_supported(void);
// Feature ABI: ring-signature keygen.
// output memory is allocated by AOEM and must be released with aoem_free.
// return code:
//  0 = call succeeded
// -2 = invalid argument
// -4 = keygen error
// -5 = capability not built (privacy-verify feature disabled)
AOEM_API int32_t aoem_ring_signature_keygen_v1(
  uint8_t** out_public_key_ptr,
  size_t* out_public_key_len,
  uint8_t** out_secret_key_ptr,
  size_t* out_secret_key_len
);
// Feature ABI: ring-signature sign (Web30-compatible output payload).
// ring_json accepts:
//  1) [[u8;32], ...]
//  2) {"ring_members":[[u8;32], ...]}
// output signature_json schema matches verify input schema.
// output memory is allocated by AOEM and must be released with aoem_free.
// return code:
//  0 = call succeeded
// -2 = invalid argument
// -4 = decode/sign error
// -5 = capability not built (privacy-verify feature disabled)
AOEM_API int32_t aoem_ring_signature_sign_web30_v1(
  const uint8_t* ring_json_ptr,
  size_t ring_json_len,
  uint32_t secret_index,
  const uint8_t* secret_key_ptr,
  size_t secret_key_len,
  const uint8_t* public_key_ptr,
  size_t public_key_len,
  const uint8_t* message_ptr,
  size_t message_len,
  uint64_t amount_lo,
  uint64_t amount_hi,
  uint8_t** out_signature_json_ptr,
  size_t* out_signature_json_len
);
AOEM_API int32_t aoem_ring_signature_verify_web30_v1(
  const uint8_t* signature_json_ptr,
  size_t signature_json_len,
  const uint8_t* message_ptr,
  size_t message_len,
  uint64_t amount_lo,
  uint64_t amount_hi,
  uint32_t* out_valid
);
// Feature ABI: ring-signature batch verify (Web30-compatible payload).
// batch_json schema:
// [
//   {
//     "signature": { ... Web30RingSignatureV1 ... },
//     "message": [u8, ...],          // raw message bytes
//     "amount_lo": u64,
//     "amount_hi": u64
//   },
//   ...
// ]
// Outputs:
// - out_results: byte bitmap, 1=valid, 0=invalid (same order as input array)
// - out_valid_count: number of valid items
// return code:
//  0 = call succeeded
// -2 = invalid argument
// -4 = decode/verify error
// -5 = capability not built (privacy-verify feature disabled)
AOEM_API int32_t aoem_ring_signature_verify_batch_web30_v1(
  const uint8_t* batch_json_ptr,
  size_t batch_json_len,
  uint8_t** out_results_ptr,
  size_t* out_results_len,
  uint32_t* out_valid_count
);
// Feature ABI: Groth16 fixed-circuit prove.
// Witness wire (little-endian, 24 bytes):
//   [a:u64][b:u64][c:u64], with constraint a*b == c
// Outputs:
// - out_vk: PreparedVerifyingKey<Bls12_381> bytes (arkworks uncompressed wire)
// - out_proof: Proof<Bls12_381> bytes (arkworks uncompressed wire)
// - out_public_inputs: FR_VEC_WIRE_V1 for [c]
// return code:
//  0 = call succeeded
// -2 = invalid argument / malformed witness
// -4 = prove/encode error
// -5 = capability not built (privacy-verify feature disabled)
AOEM_API int32_t aoem_groth16_prove_v1(
  const uint8_t* witness_ptr,
  size_t witness_len,
  uint8_t** out_vk_ptr,
  size_t* out_vk_len,
  uint8_t** out_proof_ptr,
  size_t* out_proof_len,
  uint8_t** out_public_inputs_ptr,
  size_t* out_public_inputs_len
);
// Feature ABI: Groth16 batch prove.
// Input:
// - witnesses wire: [count:u32_le][len:u32_le][bytes...][len:u32_le][bytes...]...
// - each witness item bytes: same as aoem_groth16_prove_v1 witness wire (24 bytes [a][b][c]).
// Outputs:
// - out_vk: PreparedVerifyingKey<Bls12_381> bytes (shared for batch, arkworks uncompressed wire)
// - out_proofs_wire: len-prefixed blob list wire of proof bytes (same count as input)
// - out_public_inputs_wire: len-prefixed blob list wire of FR_VEC_WIRE_V1 payloads (same count as input)
// return code:
//  0 = call succeeded
// -2 = invalid argument / malformed witness wire
// -4 = prove/encode/self-verify error
// -5 = capability not built (privacy-verify feature disabled)
AOEM_API int32_t aoem_groth16_prove_batch_v1(
  const uint8_t* witnesses_wire_ptr,
  size_t witnesses_wire_len,
  uint8_t** out_vk_ptr,
  size_t* out_vk_len,
  uint8_t** out_proofs_wire_ptr,
  size_t* out_proofs_wire_len,
  uint8_t** out_public_inputs_wire_ptr,
  size_t* out_public_inputs_wire_len
);
// Feature ABI: Groth16 single-proof verify.
// Input contracts:
// - vk_ptr/vk_len: PreparedVerifyingKey<Bls12_381> bytes (arkworks uncompressed unchecked wire).
// - proof_ptr/proof_len: Proof<Bls12_381> bytes (arkworks uncompressed unchecked wire).
// - public_inputs_ptr/public_inputs_len: FR_VEC_WIRE_V1
//   [count:u32_le][Fr0(uncompressed)][Fr1(uncompressed)]...
// return code:
//  0 = call succeeded (out_valid is 0/1)
// -2 = invalid argument
// -4 = decode/verify error
// -5 = capability not built (privacy-verify feature disabled)
AOEM_API int32_t aoem_groth16_verify_v1(
  const uint8_t* vk_ptr,
  size_t vk_len,
  const uint8_t* proof_ptr,
  size_t proof_len,
  const uint8_t* public_inputs_ptr,
  size_t public_inputs_len,
  uint32_t* out_valid
);
// Feature ABI: Groth16 batch verify.
// Shared verifying key:
// - vk_ptr/vk_len: PreparedVerifyingKey<Bls12_381> bytes (arkworks uncompressed unchecked wire)
// Batch wire for proofs/public-inputs (both are required, same count):
// - [count:u32_le][len:u32_le][bytes...][len:u32_le][bytes...]...
// - proofs wire item bytes: Proof<Bls12_381> bytes (arkworks uncompressed unchecked wire)
// - public_inputs wire item bytes: FR_VEC_WIRE_V1
// Output:
// - out_results: byte bitmap in input order (1=valid, 0=invalid)
// - out_valid_count: count(valid)
// return code:
//  0 = call succeeded
// -2 = invalid argument / count mismatch
// -4 = decode/verify error
// -5 = capability not built (privacy-verify feature disabled)
AOEM_API int32_t aoem_groth16_verify_batch_v1(
  const uint8_t* vk_ptr,
  size_t vk_len,
  const uint8_t* proofs_wire_ptr,
  size_t proofs_wire_len,
  const uint8_t* public_inputs_wire_ptr,
  size_t public_inputs_wire_len,
  uint8_t** out_results_ptr,
  size_t* out_results_len,
  uint32_t* out_valid_count
);
// Feature ABI: Bulletproof range prove.
// Input:
// - amount_lo/amount_hi: amount (u128 little-endian split; amount_hi must be 0 in v1)
// - bits: range bits (0 -> default 64)
// Outputs:
// - out_commitment: 32-byte commitment
// - out_proof: Bulletproof bytes
// return code:
//  0 = call succeeded
// -2 = invalid argument
// -4 = prove/verify self-check error
// -5 = capability not built (privacy-verify feature disabled)
AOEM_API int32_t aoem_bulletproof_prove_v1(
  uint64_t amount_lo,
  uint64_t amount_hi,
  uint32_t bits,
  uint8_t** out_commitment_ptr,
  size_t* out_commitment_len,
  uint8_t** out_proof_ptr,
  size_t* out_proof_len
);
// Feature ABI: Bulletproof range proof verify.
// Input contracts:
// - commitment_ptr/commitment_len: 32-byte commitment
// - proof_ptr/proof_len: Bulletproof bytes
// - bits: range bits (0 -> default 64)
// return code:
//  0 = call succeeded (out_valid is 0/1)
// -2 = invalid argument
// -4 = decode/verify error
// -5 = capability not built (privacy-verify feature disabled)
AOEM_API int32_t aoem_bulletproof_verify_v1(
  const uint8_t* commitment_ptr,
  size_t commitment_len,
  const uint8_t* proof_ptr,
  size_t proof_len,
  uint32_t bits,
  uint32_t* out_valid
);
// Feature ABI: Bulletproof batch prove.
// Input: JSON array
// [
//   { "amount_lo": u64, "amount_hi": u64, "bits": u32 },
//   ...
// ]
// Output: JSON array
// [
//   { "commitment": [u8;32], "proof": [u8,...], "bits": u32 },
//   ...
// ]
AOEM_API int32_t aoem_bulletproof_prove_batch_v1(
  const uint8_t* batch_json_ptr,
  size_t batch_json_len,
  uint8_t** out_batch_json_ptr,
  size_t* out_batch_json_len
);
// Feature ABI: Bulletproof batch verify.
// Input: same JSON array produced by aoem_bulletproof_prove_batch_v1.
// Output:
// - out_results: byte bitmap (1=valid, 0=invalid)
// - out_valid_count: count(valid)
AOEM_API int32_t aoem_bulletproof_verify_batch_v1(
  const uint8_t* batch_json_ptr,
  size_t batch_json_len,
  uint8_t** out_results_ptr,
  size_t* out_results_len,
  uint32_t* out_valid_count
);
// Feature ABI: RingCT transaction prove/generate.
// v1 generates synthetic inputs/keys; it does not spend a wallet's existing
// output. The generated payload is admitted only by the same process cache.
// Input:
// - message_ptr/message_len: transaction message (bound to ring signature)
// - amount_lo/amount_hi: amount (u128 little-endian split; amount_hi must be 0 in v1)
// - ring_size: ring member count (>=2)
// Output:
// - out_tx_payload_json: JSON payload of PrivacyTransaction
// return code:
//  0 = call succeeded
// -2 = invalid argument
// -4 = generation/verify self-check error
// -5 = capability not built (privacy-verify feature disabled)
AOEM_API int32_t aoem_ringct_prove_v1(
  const uint8_t* message_ptr,
  size_t message_len,
  uint64_t amount_lo,
  uint64_t amount_hi,
  uint32_t ring_size,
  uint8_t** out_tx_payload_json_ptr,
  size_t* out_tx_payload_json_len
);
// Feature ABI: RingCT batch prove/generate.
// Input: JSON array
// [
//   { "message": [u8,...], "amount_lo": u64, "amount_hi": u64, "ring_size": u32 },
//   ...
// ]
// Output: JSON array of PrivacyTransaction payloads.
AOEM_API int32_t aoem_ringct_prove_batch_v1(
  const uint8_t* batch_json_ptr,
  size_t batch_json_len,
  uint8_t** out_batch_json_ptr,
  size_t* out_batch_json_len
);
// Production privacy ABI when built with privacy-verify: unified privacy-native execution.
// Current RingCt v1 admits exact, locally generated cached payloads only.
// A cold process rejects remote payloads. accepted/state_materialized do not
// establish ledger input ownership or authorize a confidential asset transfer.
// Do not bypass admission using legacy verify or host-supplied trust flags.
// Request JSON v1:
// {
//   "version": 1,
//   "kind": "RingCt",
//   "backend": "Cpu" | "FullGpu" | "Auto",
//   "transactions": [
//     { "encoding": "hex" | "json", "data": "..." }
//   ]
// }
// For encoding="hex", data is hex-encoded JSON bytes of a PrivacyTransaction.
// For encoding="json", data can be either a JSON object or a JSON string.
// Response JSON v1:
// {
//   "version": 1,
//   "accepted": bool,
//   "status": "Accepted" | "Rejected" | "Failed",
//   "error_code": null | "UnsupportedKind" | "AdmissionRejected" |
//                 "BackendUnavailable" | "ExecutionRejected" |
//                 "StateMaterializationFailed",
//   "error_reason": null | string,
//   "backend_used": "Cpu" | "FullGpu" | "Auto",
//   "gpu_path_hit": bool,
//   "cpu_core_triggered_any": bool,
//   "cpu_slow_path_triggered_any": bool,
//   "state_materialized": bool,
//   "tx_results": [
//     { "accepted": bool, "error_code": null | string, "error_reason": null | string }
//   ]
// }
// JSON v2 extends THIS SAME symbol; it does not use the historical prove cache.
// Fixed classic profile (NOT post-quantum), exact Host-computed u64 fee:
// {"version":2,"profile":"clsag_bpplus_edwards_u64_v1","backend":"Cpu",
//  "transactions":[{"transaction_hex":"<canonical lower-case hex>","context":{
//    "expected_domain":[/*32 bytes*/],"expected_exact_fee":7,
//    "rings":[{"members":[{"output_index":0,"public_key":[/*32 bytes*/],
//                           "commitment":[/*32 bytes*/]} /*16 members*/]}]}}]}
// Domain, fee, rings and indices MUST be independently authenticated by the Host,
// never copied untrusted from a submitting transaction. Rings are in serialized
// transaction input order, with strictly increasing member indices. All points
// are Edwards-curve canonical encodings, NOT the legacy Ristretto profile.
// v2 rejects unknown/duplicate fields at every level. Limits: JSON <=16 MiB,
// 1..32 transactions, binary tx <=128 KiB, 1..32 input rings, exactly 16 members.
// Auto (the default) tries CUDA, then hardware Vulkan (discrete preferred),
// then the reference CPU verifier. FullGpu requires a GPU verifier.
// When available, verification_device names the adapter that evaluated the batch.
// Backend failure is returned explicitly. No private wallet witness is accepted.
// v2 responses set version=2, profile, accepted, proof_verified, status, errors,
// backend_used, route_id and tx_results. Each accepted item includes verification:
// {transaction_hash:[32 bytes],domain:[32 bytes],exact_fee:u64,key_images:[[32 bytes]],
//  outputs:[{public_key:[32 bytes],commitment:[32 bytes],encrypted_amount:[8 bytes],
//            view_tag:u8}]}. Rejected items have NO verification summary.
// Batch accepted/proof_verified is true only if ALL items pass; all items sharing
// a key image in that batch are rejected. Mixed-batch valid non-conflicting items
// can retain their individual proof_verified summary. This never commits a batch.
// ALWAYS false in v2: state_materialized, ledger_committed, post_quantum,
// ring_ledger_authorization_verified, historical_double_spend_checked. Success
// means only cryptographic verification against the supplied public context.
// Host still enforces ledger membership, historical double-spend rejection and
// atomic asset commit; independent requests do not maintain a spent-image set.
// v1 request/response/cache behavior above remains unchanged. v2 schema/size
// errors return -2 plus failure JSON; proof/backend/license rejection returns 0
// plus a non-accepted response. Infrastructure failure (including unavailable
// entropy) or a caught internal panic returns -4/status=Failed, fail-closed.
// Inspect response.accepted, not only the C return code. Feature-not-built is -5.
// The v2 operation "InspectSpendLocations" takes expected_domain and an array
// of transaction_hex strings. The v2 operation "InspectFeeSealedSpendLocations"
// takes expected_domain and transactions containing transaction_hex,
// fee_statement and fee_proof_hex. Each fee_statement contains 32-byte arrays
// spend_binding, transfer_amount, rounded_quote, charged_fee, authorized_cap,
// service_budget and network_budget. Fee proof bytes use the canonical AOEMFEE1
// frame and the transaction and proof hex must be lowercase and unprefixed.
// Inspection returns the requested operation and ordered locations with
// proof_verified=false. A sealed transaction must carry zero explicit fee and
// one exact trailing attachment seal. Fee equations, signatures, treasury
// recipients and input membership require separate validation.
// Output memory is allocated by AOEM and must be released with aoem_free.
AOEM_API int32_t aoem_privacy_execute_v1(
  const uint8_t* request_ptr,
  size_t request_len,
  uint8_t** out_response_ptr,
  size_t* out_response_len
);
/* Local wallet compute, single AOV2 operation opcode 116 with key
 * "compute.crypto.classic_wallet_build_transfer_v1". All integers are LE.
 * Value: "AOWV0001", sequence:u64, id_len:u16, input_count:u8,
 * payment_count:u8, domain[32], spend_key[32], view_key[32], exact_fee:u64,
 * id[id_len], then each input: signer_index:u8, private_record_len:u16,
 * AOEMWO01[private_record_len], and 16 ring members of (output_index:u64,
 * public_key[32], commitment[32]), then each payment: public_spend_key[32],
 * public_view_key[32], amount:u64. All private inputs stay in the local process.
 * Consume via aoem_compute_result_take_v1 on the same context, id and sequence.
 * Result: "AOWR0001", backend:u32, device_name_len:u16, tx_len:u32,
 * UTF-8 device_name[device_name_len], signed_tx[tx_len].
 * "AOWV0002" replaces exact_fee with rate_bps:u16, rounding:u8 (0 floor,
 * 1 ceil), minimum:u128, maximum:u128, service_share_bps:u16,
 * split_remainder:u8 (0 service, 1 network), authorized_cap:u64,
 * transfer_ordinal:u8, service_ordinal:u8, network_ordinal:u8. It takes
 * three distinct caller payments plus the existing wallet change.
 * "AOWR0002" adds proof_len:u16 and seven 32-byte fields after tx_len:
 * spend_binding, transfer_amount, rounded_quote, charged_fee, authorized_cap,
 * service_budget, network_budget. After the name and tx, proof[proof_len]
 * carries the signed fee attachment. The caller must erase the input frame.
 *
 * Public sealed fee verification uses opcode 117 and key
 * "compute.crypto.classic_privacy_verify_v1". Value: "AOPV0001",
 * sequence:u64, id_len:u16, id[id_len], then v2 JSON with profile,
 * operation "VerifyFeeSealedTransfers", optional backend, fee_policy and
 * transactions. Each transaction has transaction_hex, context, fee_statement,
 * and fee_proof_hex. Fee policy has rate_bps, rounding ("Floor" or "Ceil"),
 * minimum and maximum (canonical decimal strings), service_share_bps, and
 * split_remainder ("Service" or "Network"). The result is public JSON.
 * The caller independently authenticates ring context and which outputs
 * fulfill the payment and fee roles before ledger admission. */

/* Compatibility local wallet ABI. New callers use the compute semantic above.
 * Builds a classic CLSAG/Bulletproofs+ transaction with an exact fee.
 * Run in the wallet process. Caller owns and erases all private input buffers.
 * Ring membership, domain and fee come from the authenticated host context.
 * private_record is the wallet's encoded AOEMWO01 record for the owned output.
 * A successful call returns signed public bytes; release once with aoem_free.
 * backend identifies the selected wallet implementation: 1 CPU, 2 CUDA, 3 Vulkan.
 * Backend ID alone does not attest which individual stages run on that device.
 * No network submission. Status: 0 success, -2 invalid input or witness,
 * -4 execution failed, -5 feature absent, -6 entitlement unavailable.
 * All arrays must be valid and aligned. Output slots must not overlap any input. */
typedef struct {
    uint64_t output_index;
    uint8_t public_key[32];
    uint8_t commitment[32];
} AoemWalletRingMemberV1;
typedef struct {
    const uint8_t* private_record;
    size_t private_record_len;
    const AoemWalletRingMemberV1* members;
    size_t member_count;
    uint32_t signer_index;
} AoemWalletSpendV1;
typedef struct {
    uint8_t public_spend_key[32];
    uint8_t public_view_key[32];
    uint64_t amount;
} AoemWalletPaymentV1;
typedef struct {
    uint8_t domain[32];
    const uint8_t* spend_key; /* 32 canonical scalar bytes */
    const uint8_t* view_key; /* 32 canonical scalar bytes */
    const AoemWalletSpendV1* inputs;
    size_t input_count;
    const AoemWalletPaymentV1* payments;
    size_t payment_count;
    uint64_t exact_fee;
} AoemClassicWalletRequestV1;
typedef struct {
    uint32_t backend;
    uint8_t device_name[256]; /* NUL-terminated UTF-8, empty for CPU or unavailable name */
} AoemWalletRouteV1;
AOEM_API int32_t aoem_classic_wallet_build_transfer_v1(
    const AoemClassicWalletRequestV1* request, uint8_t** out_transaction,
    size_t* out_len, AoemWalletRouteV1* out_route
);
// KMS/HSM sign baseline ABI (host integration hook).
// Mode selection:
// - AOEM_FFI_KMS_MODE=local|plugin|none   (default: local)
// - AOEM_FFI_HSM_MODE=local|plugin|none   (default: local)
// - In local mode, KMS/HSM calls route to local ML-DSA signer.
// - In plugin mode, AOEM tries sidecar plugin symbols:
//   aoem_kms_sign_v1 / aoem_hsm_sign_v1 / aoem_free.
//   AOEM copies plugin signature output into host-owned buffer before return,
//   and uses plugin aoem_free to release plugin-owned temporary output.
// - In none mode, returns capability-not-built semantics (-5).
// Optional plugin discovery env:
// - AOEM_FFI_KMS_PLUGIN / AOEM_FFI_KMS_PLUGIN_DIR
// - AOEM_FFI_HSM_PLUGIN / AOEM_FFI_HSM_PLUGIN_DIR
// v1 uses the same signature contract as ML-DSA sign:
// - level: 44/65/87 (legacy 2/3/5 aliases accepted by Rust implementation)
// - key_material: raw private key bytes (provider-resolved by host side)
// output memory is allocated by AOEM and must be released with aoem_free.
AOEM_API int32_t aoem_kms_sign_v1(
  uint32_t level,
  const uint8_t* key_material_ptr,
  size_t key_material_len,
  const uint8_t* message_ptr,
  size_t message_len,
  uint8_t** out_signature_ptr,
  size_t* out_signature_len
);
AOEM_API int32_t aoem_hsm_sign_v1(
  uint32_t level,
  const uint8_t* key_material_ptr,
  size_t key_material_len,
  const uint8_t* message_ptr,
  size_t message_len,
  uint8_t** out_signature_ptr,
  size_t* out_signature_len
);
// Internal/compatibility ABI: scheduler heuristic helper, not a primary host contract.
AOEM_API uint32_t aoem_recommend_parallelism(
  uint64_t txs,
  uint32_t batch,
  uint64_t key_space,
  double rw
);
// Production ABI: creates and destroys AOEM execution contexts.
AOEM_API void* aoem_create(void);
AOEM_API void* aoem_create_with_options(const aoem_create_options_v1* opts);
AOEM_API void aoem_destroy(void* handle);
// Internal/compatibility ABI: disabled by default in production profile; prefer
// aoem_execute_batch or aoem_execute_ops_*.
AOEM_API int32_t aoem_execute(
  void* handle,
  const uint8_t* input_ptr,
  size_t input_len,
  uint8_t** output_ptr,
  size_t* output_len
);
// Production ABI: primary batch execution entrypoint.
// Output format:
// - default: AOER binary envelope (high-performance path)
// - compatibility: JSON only when AOEM_FFI_RESPONSE_JSON=1
// Production guard:
// - aoem_execute is disabled by default in production profile
// - enable only for debug with AOEM_FFI_ENABLE_SINGLE_EXEC=1
// Fast discard mode:
// - pass output_ptr=NULL and output_len=NULL to execute without allocating response bytes
AOEM_API int32_t aoem_execute_batch(
  void* handle,
  const uint8_t* input_ptr,
  size_t input_len,
  uint8_t** output_ptr,
  size_t* output_len
);
// Production ABI: domain-neutral opaque semantic task scheduling.
// AOEM runs callbacks concurrently on its resident worker pool and preserves
// descriptor/output ordering. The callback must be thread-safe and must not
// unwind across the C ABI boundary.
AOEM_API int32_t aoem_execute_semantic_batch_v1(
  void* handle,
  aoem_semantic_task_v1* tasks_ptr,
  uint32_t task_count,
  aoem_semantic_task_callback_v1 callback,
  void* user_data,
  aoem_exec_v2_result* out_result
);
// Production ABI: nonblocking domain-neutral semantic scheduling. Inputs are
// copied before return; completion is called exactly once after all callbacks.
AOEM_API int32_t aoem_submit_semantic_batch_v1(
  void* handle,
  const aoem_semantic_input_v1* inputs_ptr,
  uint32_t input_count,
  aoem_semantic_input_callback_v1 callback,
  aoem_semantic_completion_callback_v1 completion,
  void* user_data
);
// Production ABI: nonblocking domain-neutral semantic continuation graph.
// Seed inputs are copied before return. Each callback may emit zero or more
// child inputs; AOEM copies and schedules them on the same resident worker pool.
// Completion runs exactly once after every seed and emitted task has finished.
AOEM_API int32_t aoem_submit_semantic_graph_v1(
  void* handle,
  const aoem_semantic_input_v1* seeds_ptr,
  uint32_t seed_count,
  aoem_semantic_graph_callback_v1 callback,
  aoem_semantic_completion_callback_v1 completion,
  void* user_data
);
// Production ABI: bounded, nonblocking, fixed-descriptor semantic task graph.
// AOEM is the sole scheduler. max_queued_tasks/event_capacity bound concurrent
// residency, not total graph work. Context retain/release calls are balanced.
AOEM_API int32_t aoem_submit_semantic_graph_v2(
  void* handle,
  const aoem_task_descriptor_v2* seeds_ptr,
  uint32_t seed_count,
  const aoem_graph_submit_options_v2* options,
  const aoem_graph_callbacks_v2* callbacks
);
// Production ABI: V2 scheduler plus fixed atomic write-set admission. The
// writer is bound once to an already-open AOEM RocksDB provider handle.
AOEM_API int32_t aoem_bind_semantic_atomic_writer_v1(
  void* handle,
  uint64_t database_id,
  uint32_t queue_capacity,
  uint32_t max_batch_sets
);
// Generic nonblocking submission to the process-bound atomic writer.
// AOEM invokes completion exactly once for accepted sets and never invokes it
// when this call returns a synchronous error or AOEM_STATUS_WOULD_BLOCK.
// ABI V1 remains inline-only. ABI V2 additionally accepts PUT_BORROWED_V2:
// value_len must be 16; value[0..8] holds the address as uint64 little-endian,
// and value[8..16] the byte length as uint64 little-endian. The address must be
// non-null even for an empty PUT. Reserved bytes, unused key bytes and value
// bytes after the descriptor must be zero. Each borrowed value is at most
// 65535 bytes; all active values combined are at most 262140 bytes in four slots.
// The host keeps these ranges readable and immutable until this call returns.
// AOEM validates all descriptors, then copies the ranges into kernel-owned
// storage before return; accepted asynchronous writes retain no host pointer.
// A WOULD_BLOCK retry supplies valid ranges again. Borrowed ABI V2 is accepted
// only here, never in semantic-graph admission/task/completion write sets.
AOEM_API int32_t aoem_submit_atomic_write_v1(
  void* handle,
  const aoem_atomic_write_set_v1* write_set,
  aoem_atomic_write_completion_callback_v1 completion,
  void* user_data
);
AOEM_API int32_t aoem_submit_semantic_graph_v3(
  void* handle,
  const aoem_task_descriptor_v2* seeds_ptr,
  uint32_t seed_count,
  const aoem_graph_submit_options_v3* options,
  const aoem_graph_callbacks_v3* callbacks
);
AOEM_API int32_t aoem_cancel_semantic_graph_v2(
  void* handle,
  uint64_t graph_id
);
AOEM_API uint64_t aoem_semantic_graph_v2_active_count(void* handle);
// Production ABI: immutable domain-neutral Word256 forward column programs.
// digest_out must point to 32 writable bytes. Submission is nonblocking;
// callbacks may run concurrently and their output pointers are callback-local.
AOEM_API int32_t aoem_forward_program_register_v1(
  void* handle,
  const aoem_forward_program_descriptor_v1* descriptor,
  uint64_t* program_id_out,
  uint8_t* digest_out
);
// Unregister one immutable program. Already-admitted submissions retain their
// owners; new submissions using this id fail. Resident device resources are
// reclaimed after the final admitted owner exits.
AOEM_API int32_t aoem_forward_program_release_v1(
  void* handle,
  uint64_t program_id
);
AOEM_API int32_t aoem_forward_program_gpu_register_v2(
  void* handle,
  const aoem_forward_program_gpu_descriptor_v2* descriptor,
  uint64_t* program_id_out,
  uint8_t* digest_out
);
AOEM_API int32_t aoem_forward_program_gpu_register_v3(
  void* handle,
  const aoem_forward_program_gpu_descriptor_v3* descriptor,
  uint64_t* program_id_out,
  uint8_t* digest_out
);
AOEM_API int32_t aoem_forward_program_submit_v1(
  void* handle,
  const aoem_forward_submit_v1* submit,
  aoem_forward_row_callback_v1 row_callback,
  aoem_forward_completion_callback_v1 completion_callback,
  void* user_data,
  uint64_t* submission_id_out
);
AOEM_API int32_t aoem_forward_adjacency_register_v1(
  void* handle,
  const aoem_forward_adjacency_descriptor_v1* descriptor,
  uint64_t* adjacency_id_out,
  uint8_t* digest_out
);
AOEM_API int32_t aoem_forward_adjacency_release_v1(
  void* handle,
  uint64_t adjacency_id
);
// Cooperative cancellation for one admitted forward-adjacency submission.
// Completion is still invoked exactly once after active bounded lanes exit.
AOEM_API int32_t aoem_forward_adjacency_cancel_v1(
  void* handle,
  uint64_t submission_id
);
AOEM_API int32_t aoem_forward_adjacency_submit_v1(
  void* handle,
  const aoem_forward_adjacency_request_v1* request,
  aoem_forward_adjacency_row_callback_v1 row_callback,
  aoem_forward_adjacency_completion_callback_v1 completion_callback,
  void* user_data,
  uint64_t* submission_id_out
);
AOEM_API int32_t aoem_forward_adjacency_submit_v2(
  void* handle,
  const aoem_forward_adjacency_request_v2* request,
  aoem_forward_adjacency_row_callback_v1 row_callback,
  aoem_forward_adjacency_completion_callback_v1 completion_callback,
  void* user_data,
  uint64_t* submission_id_out
);
// Existing adjacency V3-V10 exports: source/header alignment only, not a new
// product promotion. Resolve actual binary symbols and capability/build scope.
// New third-party computation integration still follows aoem_execute_ops_wire_v1.
//
// V3-V5 copy request arrays before return. All versions retain the original
// AoemCtx runtime; accepted submissions keep callbacks/user_data/context live
// through the final completion callback. Callbacks may start before submit
// returns and run on AOEM worker threads; synchronize shared data and never
// unwind or destroy the context from a callback. Path/output/metrics pointers
// are borrowed for that callback only. Cancellation does not release storage
// before completion; admitted work/callbacks drain under the existing owner.
AOEM_API int32_t aoem_forward_adjacency_submit_v3(
  void* handle, const aoem_forward_adjacency_request_v3* request,
  aoem_forward_adjacency_row_callback_v3 row_callback,
  aoem_forward_adjacency_completion_callback_v1 completion_callback,
  void* user_data, uint64_t* submission_id_out
);
AOEM_API int32_t aoem_forward_adjacency_submit_v4(
  void* handle, const aoem_forward_adjacency_request_v4* request,
  aoem_forward_adjacency_row_callback_v4 row_callback,
  aoem_forward_adjacency_completion_callback_v1 completion_callback,
  void* user_data, uint64_t* submission_id_out
);
AOEM_API int32_t aoem_forward_adjacency_submit_v5(
  void* handle, const aoem_forward_adjacency_request_v5* request,
  aoem_forward_adjacency_row_callback_v5 row_callback,
  aoem_forward_adjacency_completion_callback_v1 completion_callback,
  void* user_data, uint64_t* submission_id_out
);
// Deferred versions require all three callbacks. prepare fills a V5 request
// inside the same submission id. See prepare_callback_v6's array lifetime.
AOEM_API int32_t aoem_forward_adjacency_submit_v6(
  void* handle, const aoem_forward_adjacency_deferred_v6* descriptor,
  aoem_forward_adjacency_prepare_callback_v6 prepare_callback,
  aoem_forward_adjacency_row_callback_v6 row_callback,
  aoem_forward_adjacency_completion_callback_v6 completion_callback,
  void* user_data, uint64_t* submission_id_out
);
AOEM_API int32_t aoem_forward_adjacency_submit_v7(
  void* handle, const aoem_forward_adjacency_deferred_v6* descriptor,
  aoem_forward_adjacency_prepare_callback_v6 prepare_callback,
  aoem_forward_adjacency_row_callback_v6 row_callback,
  aoem_forward_adjacency_completion_callback_v7 completion_callback,
  void* user_data, uint64_t* submission_id_out
);
AOEM_API int32_t aoem_forward_adjacency_submit_v8(
  void* handle, const aoem_forward_adjacency_deferred_v8* descriptor,
  aoem_forward_adjacency_prepare_callback_v6 prepare_callback,
  aoem_forward_adjacency_row_callback_v6 row_callback,
  aoem_forward_adjacency_completion_callback_v7 completion_callback,
  void* user_data, uint64_t* submission_id_out
);
AOEM_API int32_t aoem_forward_adjacency_submit_v9(
  void* handle, const aoem_forward_adjacency_deferred_v8* descriptor,
  aoem_forward_adjacency_prepare_callback_v6 prepare_callback,
  aoem_forward_adjacency_row_callback_v6 row_callback,
  aoem_forward_adjacency_completion_callback_v8 completion_callback,
  void* user_data, uint64_t* submission_id_out
);
// V10 budget expiration reports terminal -7 after admitted operations and
// callbacks drain. Missing rows do not prove exhaustive search or a negative
// objective. This is cooperative stopping, not hard-real-time preemption.
AOEM_API int32_t aoem_forward_adjacency_submit_v10(
  void* handle, const aoem_forward_adjacency_deferred_v8* descriptor,
  aoem_forward_adjacency_prepare_callback_v6 prepare_callback,
  aoem_forward_adjacency_row_callback_v6 row_callback,
  aoem_forward_adjacency_completion_callback_v9 completion_callback,
  void* user_data, uint64_t* submission_id_out
);
// Expert ABI: trusted-host typed operation execution.
// This is the highest-throughput struct-array fast path for in-process/C/C++/Rust
// integrations and performance baselines. Prefer aoem_execute_ops_wire_v1 as the
// default product ABI for cross-language, replayable, black-box host ingestion.
AOEM_API int32_t aoem_execute_ops_v2(
  void* handle,
  const aoem_op_v2* ops_ptr,
  uint32_t op_count,
  aoem_exec_v2_result* out_result
);
// Production ABI: default generic ops-wire ingestion.
// Wire format (little-endian):
// - magic: "AOV2\0" (5 bytes)
// - version: u16 (currently 1)
// - flags: u16 (reserved; should be 0)
// - op_count: u32
// - repeated op_count times:
//   opcode:u8, flags:u8, reserved:u16,
//   key_len:u32, value_len:u32,
//   delta:i64, expect_version:u64, plan_id:u64,
//   key_bytes[key_len], value_bytes[value_len]
// This API is domain-agnostic: caller can encode any business workload
// into AOEM primitive ops without per-app host-side ExecOp struct plumbing.
// Product positioning: this is the default public execution ABI. aoem_execute_ops_v2
// remains available as an expert fast path for trusted hosts and apples-to-apples
// performance comparison.
AOEM_API int32_t aoem_execute_ops_wire_v1(
  void* handle,
  const uint8_t* input_ptr,
  size_t input_len,
  aoem_exec_v2_result* out_result
);

// Unified semantic ML-DSA verification, carried as exactly one opcode 115
// operation in aoem_execute_ops_wire_v1. Batch/vector shape belongs to the
// payload rather than the semantic name. The operation key is the exact UTF-8
// schema "compute.crypto.mldsa_verify_v1". Its binary value is:
// - magic: "AOMV0001" (8 bytes)
// - request_sequence:u64 (nonzero and strictly increasing per AOEM context)
// - request_id_len:u32 (1..128), item_count:u32 (1..4096)
// - flags:u32, reserved:u32 (must be 0)
//   0 = auto, 1 = CPU, 2 = GPU required (other values reject)
// - request_id UTF-8 bytes (ASCII alphanumeric, '-', '_' and '.' only)
// - repeated item_count times:
//   level:u32, pubkey_len:u32, message_len:u32, signature_len:u32,
//   pubkey bytes, message bytes, signature bytes
// The complete request is bounded to 32 MiB. Malformed rows reject the whole
// request; well-formed invalid signatures yield a zero result byte for that row.
// Full typed results never enter the JSON state surface. A small non-authoritative
// summary is written to aoem.compute.output/{request_id}/metadata.
//
// aoem_compute_result_take_v1 is a domain-neutral bounded binary channel. It
// consumes the result matching this AOEM context, request_id, and sequence
// exactly once, and can be reused by other compute semantics.
// Result wire:
// - magic: "AOMR0001" (8 bytes)
// - request_sequence:u64, item_count:u32, valid_count:u32
// - backend_kind:u32 (1 = CPU production,
//   4 = raw-input GPU preparation/ExpandA/reconstruction/final predicate),
//   flags:u32 (1 = byte-per-item)
// - item_count validity bytes (each 0 or 1)
// Returned memory must be released with aoem_free.
// AOEM_MLDSA_VERIFY_BACKEND selects auto, cpu, or gpu-required. A required GPU
// failure is returned as an error and never silently converted to a CPU result.
// Parameter-set GPU availability is reported by aoem_capabilities_json().
AOEM_API int32_t aoem_compute_result_take_v1(
  void* handle,
  const uint8_t* request_id_ptr,
  size_t request_id_len,
  uint64_t request_sequence,
  uint8_t** output_ptr,
  size_t* output_len
);

// Typed-relation resident training session protocol carried only as the value
// of compute.ai.sgm_infer_v1 in aoem_execute_ops_wire_v1. All integers and FP32
// bit patterns are little-endian. Request header (32 bytes):
//   "AOTR\0", version:u16, command:u8, reserved:u8, header_len:u8,
//   reserved[2], body_len:u32, session_id:u64, request_id:u64.
// Result header (40 bytes) replaces the magic with "AOTS\0" and appends
// status:i32,reserved:u32. Reserved fields must be zero. Create seals one arm,
// dimensions, optimizer, global norm clip, and initialization seed. Train and
// evaluate carry typed entity/relation ID arrays. TrainCycle repeats the same
// Train update over an encoded fixed-batch cycle while state remains resident;
// its numerical and optimizer ordering is identical to repeated Train commands.
// TrainCycle body: expected_parameter_version:u64, update_count:u32,
// batch_count:u32, then repeated batch_body_len:u32, reserved:u32,
// batch_body[batch_body_len]. Its result body is parameter_version:u64,
// optimizer_step:u64, updates_applied:u32, batch_count:u32, mean_ce:f32,
// pointer_exact:f32, pre_clip_gradient_norm:f32, applied_scale:f32.
// Export returns an APFLTRM v1 digest-bound parameter material. No Vulkan handle
// or AOEM Rust layout crosses this protocol boundary.
#define AOEM_AI_TYPED_RELATION_WIRE_VERSION_V1 1u
#define AOEM_AI_TYPED_RELATION_COMMAND_CREATE_V1 1u
#define AOEM_AI_TYPED_RELATION_COMMAND_TRAIN_V1 2u
#define AOEM_AI_TYPED_RELATION_COMMAND_EVALUATE_V1 3u
#define AOEM_AI_TYPED_RELATION_COMMAND_EXPORT_V1 4u
#define AOEM_AI_TYPED_RELATION_COMMAND_CLOSE_V1 5u
#define AOEM_AI_TYPED_RELATION_COMMAND_QUERY_INFO_V1 6u
#define AOEM_AI_TYPED_RELATION_COMMAND_TRAIN_CYCLE_V1 7u
#define AOEM_AI_TYPED_RELATION_ARM_EQUIVARIANT_CANDIDATE_V1 1u
#define AOEM_AI_TYPED_RELATION_ARM_CAUSAL_TUPLE_ATTENTION_V1 2u
#define AOEM_AI_TYPED_RELATION_ARM_INVARIANT_SET_POOL_V1 3u
// Production ABI: host-neutral binary RocksDB provider.
//
// Request:  AOSQ | version:u16 | opcode:u16 | payload_len:u32 | payload.
// Response: AOSR | version:u16 | opcode:u16 | status:i32 | payload_len:u32 | payload.
// All integers are little-endian. Opcodes:
//   1 open, 2 close, 3 get, 4 multi_get, 5 write_batch,
//   6 snapshot_open, 7 snapshot_close, 8 scan_range.
// Payloads:
//   open: path_len:u32, path[path_len], max_open_files:u32,
//     write_buffer_bytes:u64, block_cache_bytes:u64,
//     max_background_jobs:u32, sync_every:u32, compression:u8.
//   close: db_id:u64.
//   get: db_id:u64, snapshot_id:u64, key_len:u32, key[key_len].
//   multi_get: db_id:u64, snapshot_id:u64, count:u32,
//     repeated key_len:u32, key[key_len].
//   write_batch: db_id:u64, count:u32, repeated kind:u8 (1=put,2=delete),
//     key_len:u32, key[key_len], and for put value_len:u32, value[value_len].
//   snapshot_open: db_id:u64. snapshot_close: db_id:u64, snapshot_id:u64.
//   scan_range: db_id:u64, snapshot_id:u64, start_len:u32, start[start_len],
//     end_len:u32, end_exclusive[end_len], limit:u32 (1..4096).
// Successful open/snapshot_open responses contain the returned u64 id.
// Read responses contain count:u32 followed by repeated found:u8,
// value_len:u32, value[value_len]. Error response payloads are UTF-8 details.
// Range responses contain count:u32 followed by repeated key_len:u32, key,
// value_len:u32, value. Range order is the database bytewise key order.
// Every database operation carries db_id:u64. Read operations additionally
// carry snapshot_id:u64 (zero selects the live database). One AOEM context may
// own multiple independent database ids; different ids have independent DB
// handles, WALs, caches, batches, and snapshot sets and may execute in parallel.
// The same path cannot be opened twice in one context.
// Values are opaque bytes; this contract never encodes JSON or host schemas.
// Available when AOEM is built with the rocksdb-persistence feature.
AOEM_API int32_t aoem_storage_provider_wire_v1(
  void* handle,
  const uint8_t* request_ptr,
  size_t request_len,
  uint8_t** out_ptr,
  size_t* out_len
);
// Production ABI: JSON state materialization/read/snapshot surface.
// Request and response payloads are UTF-8 JSON envelopes allocated/freed with aoem_free.
AOEM_API int32_t aoem_state_write_v1(
  const uint8_t* request_ptr,
  size_t request_len,
  uint8_t** out_ptr,
  size_t* out_len
);
AOEM_API int32_t aoem_state_read_v1(
  const uint8_t* request_ptr,
  size_t request_len,
  uint8_t** out_ptr,
  size_t* out_len
);
AOEM_API int32_t aoem_state_snapshot_v1(
  const uint8_t* request_ptr,
  size_t request_len,
  uint8_t** out_ptr,
  size_t* out_len
);

// Feature ABI: generic primitive execution (domain-agnostic; for AI/crypto/etc workloads).
// primitive_kind values:
//   0=sort, 1=scan, 2=scatter, 3=fft, 4=merkle, 5=ntt, 6=gemm
// backend_request values:
//   0=auto, 1=spirv-vulkan, 2=cuda
// output wire format (little-endian):
//   magic "AOPR\0" + version:u16 + flags:u16 +
//   primitive:u32 + backend_kind:u32 + stage_count:u32 +
//   values_len:u32 + indices_len:u32 + output_hash:u64 +
//   values[values_len]:u32 + indices[indices_len]:u32
// return code:
//   0 = success
//  -1 = invalid handle
//  -2 = invalid argument
//  -4 = execution/policy error
AOEM_API int32_t aoem_execute_primitive_v1(
  void* handle,
  uint32_t primitive_kind,
  uint32_t backend_request,
  uint32_t vendor_id,
  const uint32_t* values_ptr,
  uint32_t values_len,
  const uint32_t* indices_ptr,
  uint32_t indices_len,
  aoem_primitive_result_v1* out_result,
  uint8_t** output_ptr,
  size_t* output_len
);
// Batch fast discard mode:
// - pass output_ptr=NULL and output_len=NULL
// Production ABI: memory release and per-handle error inspection.
// Any AOEM-owned output buffer returned by this header must be released with aoem_free.
AOEM_API void aoem_free(uint8_t* ptr, size_t len);

// Integer binary result v1 (capability compute_checked_integer_binary_result_v1).
// AOIP0 v10 (compute_checked_integer_composition_v1): same opcode113 Run,
// numeric5, v8 header/sequence. rows is logical node count (1..65536).
// Body: resource_count u32 (1..8), export_count u32 (1..65536), resource IDs
// u64 (distinct, same context, first=header resource); then each node:
// program table index u32, guard binding, input bindings, fallback bindings.
// Input/output arities come from THAT program (unchanged local <=16 contract).
// Binding: tag0 + 32 u32 limbs; tag1 + prior node u32 + output column u32;
// tag2 + 4 u32 limbs (unsigned u128 zero-extended to i1024). Final export
// bindings follow all nodes. Exact length; <=32MiB body, <=131072 intermediate
// values. Guard must be Boolean. False skips execution and selects fallback;
// true executes existing pure program. Active domain/fault rejection aborts
// and latches all involved resources. Economic failure may be a valid output.
// Result AOIR0002: magic[8], anchor u64, sequence u64, exports u32, limbs=32
// u32, followed by exports*32 u32 limbs. No partial output. Uses the SAME take
// and free contract below. No state effects or business policy in this adapter.
// AOIP0 v9 (compute_checked_integer_dataflow_v1) extends the same Run/result
// contract with bounded cross-row input bindings. Header/sequence match v8;
// rows=logical rows (1..resident capacity, <=4096). Input body contains exactly
// rows*inputs bindings: LE u32 tag=0 + 32 LE u32 limbs; or tag=1 + prior_row u32
// + output_column u32. Only prior rows and valid output columns are allowed.
// The existing pure integer program runs each row. Rejected predecessor reads
// abort/poison; no stale/partial result. Final AOIR0001 contains logical rows.
// This is not a state-effect/business plan or a GPU-residency guarantee.
// Execute through opcode 113, AOIP0 version 8, command 2: same v7 Run header,
// input_bytes excludes the u64 LE monotonic nonzero sequence inserted at byte 40.
// i1024 only. Open/close retain strict v7; no numeric JSON state is materialized.
// One transient result per context, invalidated by the next v8 attempt. The result
// belongs to the same context/resource/sequence, can be taken once, and cannot be
// taken after close. Caller must check complete execution before taking a result.
// AOIR0001: magic[8], resource u64, sequence u64, rows u32, outputs u32,
// limbs=32 u32, reserved=0 u32; rows of outcome/fault/component/instruction u32
// (absent indices UINT32_MAX), then outputs*32 u32 LE limbs. Rejected rows have
// zero padding, not values. Bounds: rows<=4096, outputs<=16, exact length.
// All integers little-endian. No business policy or device identity in this wire.
// Output is reset on error and freed with aoem_free; take never executes work.
AOEM_API int32_t aoem_integer_result_take_v1(
    void* handle, uint64_t resource, uint64_t sequence,
    uint8_t** output_ptr, size_t* output_len);
AOEM_API const char* aoem_last_error(void* handle);

// Checked integer SSA execution through compute.ai.sgm_infer_v1 (no new C entry).
// Payload: 8 bytes "AOIP0\0\0\0", LE u32 version=1, rows (1..4096),
// program_bytes (<=1024), reserved=0; APFLINT1/2/3 program; row-major LE i64 inputs.
// APFLINT1: magic[8], u32 numeric=1,input_count,step_count,output_count.
// APFLINT2/3: same header plus u32 constant_count. Then input permutation[u32],
// constants[i64] (v2/v3), steps[opcode,left_register,right_register,failure],
// output_registers[u32]. Counts: inputs<=16, constants<=32, steps<=32, outputs1..16.
// Registers are inputs, constants, then prior SSA results. Opcodes: add0, subtract1,
// multiply2, exact_divide3, positive_modulus_remainder4, gcd5, inverse_mod6,
// floor_divide7 (v2+), equal8, less9, less_equal10, require_equal11 (v3).
// Comparisons return 0 or 1; require_equal returns left iff equal, else status7.
// Failure 0=abort, 1=no-solution only on nonexact/not-invertible.
// V2 without constants or floor_divide is noncanonical and rejected.
// V3 without opcodes8..11 is noncanonical and rejected; older versions reject them.
// Result key: <prefix>/ai/sgm_infer/integer_program/result. JSON rows contain
// status (0=ok,1=no-solution,2=overflow,3=zero divisor,4=nonexact division,
// 5=invalid modulus,6=not invertible,7=condition not met), failed_instruction (null on success),
// values (i64 array; empty on every failed row). No CPU numeric fallback.
// AOIP0 version=2 seals checked_i128_v1: APFLINT4 only, program_bytes<=2048,
// inputs are row-major little-endian signed 128-bit integers (16 bytes each).
// APFLINT4 uses the V3 layout, numeric=2, but constants occupy 16 bytes each.
// Counts, opcodes and SSA rules are unchanged. It is not accepted by
// version=1 or the i64 search ABI. Result version=2, numeric_contract=checked_i128_v1;
// values are canonical decimal strings, preserving all 128 bits through JSON.
// APFLINT4 additionally allows failure=2: claim-no-unique-solution on nonexact/
// not-invertible, returned as status8 with no values. This differs from no-solution
// (status1): a singular system may have infinitely many solutions. Both are
// program-selected claims requiring goal verification, not kernel proof claims.
// AOIP0 version=3 executes a bounded ordered call graph (APFLCG01), not search.
// program_bytes<=65536; the request rows and i128 input encoding stay unchanged.
// Graph: magic[8], LE u32 numeric=2,input_count,bank_count,call_count,output_count;
// then each Bank as u32 byte_length + APFLINT4 bytes; then each call as
// u32 bank_index,arity,argument_slots[arity]; then final output_slots[u32].
// Limits: inputs<=16, Banks1..16, calls1..16, final outputs1..16, at most64
// published call results and512 cumulative primitive instructions. Bank limits
// retain APFLINT4 semantics. Slot order is external inputs, then each call's
// result tuple. Arguments reference only inputs or prior results; no recursion.
// Every call executes, even if its result is unused. First failure aborts the
// row, clears all outputs and reports the cumulative primitive instruction index.
// Result version=3; checked_i128_v1 decimal values/statuses otherwise unchanged.
// Intermediate values and ordered calls execute in one resident GPU dispatch.
// AOIP0 version=4 executes APFLOU01 typed result programs; program_bytes<=4MiB.
// Request row bounds, reserved field and row-major signed i128 encoding are unchanged.
// Asset: magic[8]="APFLOU01", LE u32 version=1,input_count,output_count,
// domain_count,refutation_count,postcondition_count; then length-prefixed APFLCG01
// graphs in that order: domain graphs, refutation graphs, one computation graph,
// postcondition graphs. All graph lengths are LE u32. No trailing bytes permitted.
// Limits: inputs+outputs<=16, outputs>=1, domains/refutations0..16, postconditions1..16.
// Domains/refutations take original inputs and return one Boolean. Computation
// takes original inputs and returns output_count values. Postconditions take
// original inputs followed by computed values, and return one Boolean.
// Result version=4, numeric_contract=checked_i128_v1,
// outcome_contract=goal_bound_result_v1. Rows contain outcome, fault, component,
// failed_instruction and values (canonical i128 decimal strings, empty unless value).
// outcome: 0=value, 1=outside-domain, 2=refuted, 3=execution/check failure.
// Domain checks precede refutations. A successful refutation equal to1 stops
// before computation; false or faulted refutations are unestablished, not vetoes.
// Computation and all original postconditions must succeed before returning value.
// Local Bank failure claims1/2 are not promoted: primitive faults2..7 stay faults.
// AOIP0 version=5 executes APFLOU01 version=2, with one extra LE u32
// numeric_bits=1024 after postcondition_count. Embedded graph constants remain
// signed i128 and are sign-extended; all registers, operations and results use
// checked signed i1024. Inputs are 32 LE u32 two's-complement limbs per value.
// Standalone version=5 accepts selector 2 in the reserved word at byte 20
// for explicit CUDA execution of the same outcome asset. Selector 0 keeps
// the Vulkan path. A missing CUDA outcome symbol is an error without fallback.
// The CUDA response reports backend=aoem_cuda. Session-bound forms are unchanged.
// For selector 2 only, APFLOU01 asset version=3 adds LE u32 stage_count2..256
// after numeric_bits. Replace the single computation graph with stage_count
// ordered APFLCG01 graphs. The first takes original inputs; each later graph
// takes the preceding graph's ordered outputs. The last returns output_count.
// One CUDA stream dispatches the stages with device-resident handoff and a
// single final receipt. Original domain/refutation graphs run before any
// stage and postconditions read original inputs plus the final stage values.
// All stages share a single computation component in the result. A primitive
// fault there reports its index across all stages and hides all partial values.
// A version=3 asset cannot open a Vulkan resource or attach to a model session.
// Selector 2 also accepts APFLOU01 asset version=4. The v2 header's last
// numeric_bits word is followed by pool_slot_count and output_count bindings.
// A binding is a LE u32, with bit 31 selecting original inputs and the lower
// 31 bits their index. An untagged binding selects the indicated device slot.
// Then come the ordered domain components, sufficient refutations, body,
// and assertion components. Each domain/body/assertion component begins
// with a frame_count word. A frame comprises a size-prefixed APFLCG01 graph,
// followed by input_count read bindings and output_count untagged write slots.
// Domain/assertion components end in a single Boolean read binding. Each
// refutation uses one graph and its read bindings, with no wrapper or writes.
// Domains can read original inputs and writes made in that component. The
// body starts with the same availability, assertions add the committed body
// result bindings as read-only values. Each graph retains its physical ports.
// Slot availability and unique destinations are checked before device work.
// The stream keeps slot values across bounded batches; final results are
// copied only after all frames finish. Failure components count logical
// predicates plus one body, and their instruction offsets span their frames.
// v4 uses the existing 4 MiB AOIP asset envelope and explicit CUDA only.
// JSON result version=5, numeric_contract=checked_i1024_le_limbs_v1; each value
// is exactly 32 u32 limbs, least significant first. All other outcome fields,
// checks and fault semantics match version4. Precision is sealed by the asset,
// not selected by a runtime flag. Capacity overflow is failure, never UNSAT.
// component is a zero-based graph index, null only on value; failed_instruction
// is the cumulative instruction index within that graph on a primitive fault,
// otherwise null. fault=0 for value/domain rejection/refutation/false postcondition.
// This kernel executes sealed predicates, not their logical derivations. Trusted
// model compilation must bind refutations to the original goal; arbitrary supplied
// predicates are not independently certified mathematical proofs by this ABI.

// AOIP0 version=6 binds execution to an existing model session's device. Header:
// magic[8], LE u32 version=6, rows, program_bytes, numeric_version (1..5),
// LE u64 model_session_id (nonzero), then the exact program and inputs specified
// by numeric_version. This does not change numeric or program semantics.
// The entire request is validated before dispatch. An absent/closed session is
// an error; no new device or different session is used as a fallback. Dispatch
// and readback hold the session lock shared with generation and close. No model,
// language KV, conversation or parameter state is changed by integer execution.
// Results retain version=numeric_version and add resident_session_id. Standalone
// versions1..5 remain supported and their result schema is unchanged.

// AOIP0 version=7 retains a generic checked outcome program in its AOEM context.
// Capability: compute_checked_integer_resources_v7 (requires checked-compute).
// Optional command 4 (same fields as Run): RunProfiled, explicitly gated by
// compute_checked_integer_resource_profile_v1. Returns a strict five-field
// integer_resource.profiled_result v1 envelope: kind, version,
// resident_resource_id, unchanged numeric result, diagnostics. Diagnostics
// report the bound device and nullable queue timestamp duration, plus host
// upload/dispatch/readback wall costs; they are NOT business/consensus evidence.
// Ordinary Open/Run/Close schemas remain unchanged. No additional C export.
// Header (40 bytes): magic[8], LE u32 version=7, command, LE u64 resource_id,
// LE u32 numeric_version, rows, program_bytes, input_bytes; then exact body.
// command=1 Open: resource_id=0, numeric_version=4 (APFLOU01 v1/i128) or 5
// (APFLOU01 v2/i1024), rows1..4096, program_bytes1..4MiB, input_bytes=0;
// body is the validated outcome program. No model package is needed.
// command=2 Run: nonzero resource_id and exactly the opened numeric_version/rows,
// program_bytes=0, input_bytes exactly rows*input_count*(16 or 128); body is
// row-major LE signed input data. Each run replaces all inputs and outputs.
// command=3 Close: nonzero resource_id; numeric_version, rows and both lengths=0.
// Oversized, noncanonical and trailing bytes fail before device allocation.
// IDs are process-unique opaque leases, valid only in the creating AOEM context.
// Exact program bytes+numeric contract+rows share an operator, not their IDs.
// Per-context limits: 64 leases, 8 distinct live programs, 64MiB retained program
// bytes plus logical GPU program/input/output buffer extents. Driver allocation
// padding, pipelines and transient staging are not part of this byte quota.
// All aliases serialize upload/dispatch/readback; Close waits for accepted Run.
// Last Close releases the program; aoem_destroy drains async work then releases
// all leases and the lazy context-owned device. No live eviction or CPU fallback.
// Open/Close write the existing integer_program/result key, kind
// compute.ai.sgm_infer_v1.integer_resource.result, version=7, command=open/close,
// resource_id; Open also reports numeric_version, rows, input_count, output_count.
// Run keeps the version4/5 outcome schema and adds resident_resource_id.
// Row faults are ordinary reusable outcomes. Upload/dispatch/readback failures
// poison that program and fail closed; an uncertain/device-lost Vulkan runtime
// remains fail-stop even after Close/Open and requires a new AOEM context.
// Payload versions1..6 keep their existing semantics. This adds no C export.

// Bounded integer-program search through the same compute.ai.sgm_infer_v1 entry.
// Payload: "AOIS0\0\0\0", LE u32 version=1, queries1..64, asset_bytes<=65536,
// reserved=0; APFLSR01/02/03/04 asset; query/row/parameter-major LE i64 inputs.
// Asset: "APFLSR01" through "APFLSR04", LE u32 numeric=1, parameters1..8, observations1..16,
// capacity16..2048, evaluations1..262144, odd max_cost1..31, opcode_count1..8,
// constant_count0..16, seed_count0..32, checker_bytes<=1024.
// V3 adds LE u32 function_count1..8 after checker_bytes; V1/V2 have no such field.
// Then unique ordered opcodes[u32,0..7], unique constants[i64], seeds each as
// u32 byte_length + APFLINT1/2/3 bytes, V3 functions in the same length+bytes
// form, followed by the checker bytes. Each function is <=1024 bytes, 1..2
// inputs, one output, at least one arithmetic instruction, and abort-only.
// Seeds have parameters inputs, one output, arithmetic opcodes0..7 and abort
// failures only. Checker has parameters+1 inputs (last is proposed result),
// one output, abort failures only and at least one require_equal instruction.
// Search orders cost, opcode, left, right; deduplicates exact observation vectors.
// Seeds initialize the same arena and may subsequently be composed, not routed.
// Result key: <prefix>/ai/sgm_infer/integer_search/result, version1,
// numeric_contract=checked_i64_v1, backend=vulkan_spirv, universal_proof=false.
// Rows: status0=found_on_observations,1=cost_exhausted,2=evaluation_budget,
// 3=node_capacity; selected(nullable index),node_count,evaluations,nodes,values.
// A node is [kind,left/index,right,cost]; kinds0=parameter,1=constant,2=seed,
// 16+opcode=binary composition of prior nodes. APFLSR01 expanded cost: leaves1,
// binary1+left+right; seed costs saturate at max_cost+1. Seed admission is not
// cost-filtered. Failed searches return no nodes, values or selected index.
// APFLSR02 uses reusable-value planning cost: parameter/constant/seed=1,
// binary=1+left+right; independently rejects every seed/composition whose fully
// expanded expression exceeds 31 nodes. The numeric contract is unchanged.
// APFLSR03 also composes sealed functions on prior values. Node kind32+i names
// function i; left/right are its actual argument nodes (right=0 for unary).
// Function planning cost is 1+argument costs; expansion counts every repeated
// argument occurrence, constant and operator. Each function proposal charges
// its full instruction count against evaluations, even if invalid or oversized.
// Cost levels include even values; ordered primitives precede ordered functions
// at each level. Invalid calls are discarded without exposing partial values.
// APFLSR04 retains V3 composition (function_count may be zero), then adds
// LE u32 observation_capacity=observations..16, verification_count1..4096,
// verification_budget1..65536 directly after function_count. Remaining asset
// layout is identical. Each query supplies observations+verification_count rows,
// initial observations first. Values still cover only the initial observations.
// After finding a witness, the same dispatch checks its selected DAG and original
// condition on verification rows in order. The first failure, including arithmetic
// faults, is added to resident observations; search restarts with cumulative work.
// V4 rows add refinement:{restarts,verification_checks,observations_used}; status4
// means observation capacity, status5 verification budget. Each check charges one
// input evaluation of the bounded DAG/checker; it is not a primitive instruction
// counter. Status0 requires every verification input to pass on the final witness.
// Initial and verification inputs must belong to the intended goal domain. An
// invalid input cannot produce a success; no input is silently skipped or repaired.
// Cost semantics are sealed by asset magic, never an environment/runtime switch.
// Success is a finite witness only. Exhaustion is NOT mathematical unsat.
// No host search scheduler, target output array or CPU arithmetic fallback.

// Conditional ordered-call search: the same AOIS magic and unified entry,
// version=3, queries1..4, asset_bytes<=8388608, reserved=0, APFLCP01 asset,
// followed by query/row/parameter-major LE signed i128 inputs. Initial
// observations precede verification rows. No target answer array is supplied.
// APFLCP01 asset version 3 seals a deferred-sibling frontier; version 2 is rejected.
// It seals sparse F32 policy coefficients/feature indices, APFLINT4 Banks
// and APFLCG01 original-goal checkers. Policy scores, conditional normalization,
// bounded priority search, ordered call execution and refinement are resident.
// See docs/AOEM-CONDITIONAL-CALL-SEARCH-V1.md for the exact asset layout.
// Result version=3, numeric_contract=checked_i128_v1,
// policy_contract=sparse_conditional_f32_v1, universal_proof=false.
// Row fields: status,expanded,component_executions,peak_queue,
// verification_checks,refinements,calls:[{program,arguments}],outputs.
// References address all original inputs and every prior call output.
// Status0=finite witness,1=exhausted,2=expansion budget,3=queue capacity,
// 4=observation capacity,5=verification budget,6=node arena capacity.
//
// Verified search AOIS version=6 accepts only APFLVA01 version=3: the v2
// header plus u32 numeric_bits=1024 before its embedded policy. Instructions
// and signed-i128 constants are unchanged, but all operands/intermediates are
// checked signed 1024-bit values, 32 little-endian u32 limbs per input.
// GPU admission stably compacts in-domain rows not refuted by sealed proofs.
// It requires more admitted rows than initial observations; no rejected row
// is replaced or duplicated. Search uses the actual remaining row count.
// Result numeric_contract=checked_i1024_le_limbs_v1,
// admission_contract=stable_compacted_multilimb_inputs_v3; admission includes
// admitted_rows and generator_rejections. Status7 means insufficient admitted
// rows, status8 admission arithmetic fault. Neither means mathematical unsat.
// AOIS version5 and APFLVA01 versions1/2 retain their signed-i128 semantics.
// Nonzero status exposes no program. Finite success is not a universal proof;
// exhaustion is not unsatisfiability. This entry imports policy weights; it
// neither trains them nor admits natural-language requests automatically.

// Sparse conditional policy training: same AOIS magic and unified entry,
// version=4, queries=1, asset_bytes<=16777216, reserved=0, APFLST01 asset only.
// APFLST01 inner version 1 or 2, up to8192 coefficients. Inner version 2
// appends frozen_prefix (0..P); scoring includes it, only the suffix is updated.
// The asset seals initial F32 weights, sparse candidate features, categorical
// targets, explicit update order, learning rate and per-example L2 norm bound.
// Cross-entropy, gradient clipping and sequential SGD execute resident on Vulkan.
// Result at the existing integer_search/result state key has version=4 and kind
// compute.ai.sgm_infer_v1.sparse_policy_train.result; returns finite F32 weights,
// optimizer_updates, before/after_cross_entropy and before/after_top1.
// Zero updates is read-only scoring. Nonfinite/out-of-bound updates fail the
// whole request without exporting weights. No inference contract is changed.
// See docs/AOEM-SPARSE-CATEGORICAL-TRAIN-V1.md for exact layout and numeric rules.

#ifdef __cplusplus
}
#endif

#endif
