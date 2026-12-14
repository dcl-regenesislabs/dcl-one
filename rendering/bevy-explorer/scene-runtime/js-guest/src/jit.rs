//! Runtime Bytecode-to-Wasm Micro-JIT for QuickJS inside `js_guest.wasm`.
//!
//! Compiles hot `JSFunctionBytecode`s into tiny Wasm 1.0 side-modules at runtime via the
//! `dcl_engine.jit_compile` host import, sharing linear memory and growing
//! `__indirect_function_table`. Eligible functions also emit a register-resident fast entry
//! (`g`: `fast_0..4`) invoked directly from JIT callers via `call_indirect` into `e.table`,
//! bypassing `JS_CallInternal` completely.

#![allow(dead_code, non_upper_case_globals)]

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};

use crate::jit_ops::*;

#[link(wasm_import_module = "dcl_engine")]
extern "C" {
    fn jit_compile(ptr: *const u8, len: usize) -> i32;
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct JitLayout {
    off_obj_shape: u32,
    off_obj_prop: u32,
    off_obj_class_id: u32,
    off_obj_flags_byte: u32,
    fast_array_mask: u32,
    off_obj_marked_byte: u32,
    jit_marked_mask: u32,
    off_obj_arr_count: u32,
    off_obj_arr_values: u32,
    class_id_array: u32,
    off_obj_func_b: u32,
    off_obj_func_var_refs: u32,
    class_id_bytecode_func: u32,
    off_b_jit_fast_fn: u32,
    off_b_arg_count: u32,
    off_shape_jit_id: u32,
    off_shape_proto: u32,
    off_shape_prop_count: u32,
    off_str_len: u32,
    off_str_u8: u32,
    off_str_kind_byte: u32,
    str_kind_mask: u32,
    off_obj_cfunc_fn: u32,
    off_obj_cfunc_cproto: u32,
    off_obj_cfunc_magic: u32,
    class_id_c_function: u32,
    cproto_generic_magic: u32,
    js_string_includes_fn: u32,
    arr_iter_ok_epoch_addr: u32,
    arr_iter_ctx_addr: u32,
    arr_iter_proto_addr: u32,
    off_ctx_interrupt_counter: u32,
    off_ctx_rt: u32,
    off_rt_cur_sf: u32,
    proto_epoch_addr: u32,
    off_sf_cur_pc: u32,
    off_sf_prev: u32,
    off_sf_cur_func: u32,
    off_sf_is_strict: u32,
    fast_frames_addr: u32,
    fast_top_addr: u32,
    fast_frame_size: u32,
    fast_frame_cap: u32,
    stack_rem_addr: u32,
    off_fast_scratch: u32,
    fast_calls_addr: u32,
    off_js_sf: u32,
    off_js_b: u32,
    off_js_var_buf: u32,
    off_js_arg_buf: u32,
    off_js_stack_buf: u32,
    off_js_var_refs: u32,
    off_js_out_pc: u32,
    off_js_out_sp: u32,
    off_js_out_val: u32,
    off_js_this_obj: u32,
    off_js_new_target: u32,
    off_js_func_obj: u32,
    off_js_argv: u32,
    off_js_argc: u32,
    off_vr_pvalue: u32,
    cproto_f_f: u32,
    cproto_f_f_f: u32,
    fn_math_sqrt: u32,
    fn_math_fabs: u32,
    fn_math_floor: u32,
    fn_math_ceil: u32,
    fn_math_trunc: u32,
    fn_math_min_max: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct JitFnInfo {
    bc_buf: *const u8,
    bc_len: u32,
    cpool: *const u64,
    cpool_count: u32,
    arg_count: u32,
    var_count: u32,
    stack_size: u32,
    var_ref_count: u32,
    func_kind: u32,
    is_strict_mode: u32,
    from_jit: u32,
}

extern "C" {
    fn qjs_jit_layout(out: *mut JitLayout);
    fn qjs_jit_fn_info(b: *mut std::ffi::c_void, out: *mut JitFnInfo);
    fn qjs_jit_alloc_ics(
        ctx: *mut std::ffi::c_void,
        b: *mut std::ffi::c_void,
        count: u32,
    ) -> *mut u8;
    fn qjs_jit_set_fast_fn(b: *mut std::ffi::c_void, idx: i32);
    fn qjs_jit_set_frame_bytes(b: *mut std::ffi::c_void, bytes: u32);
    fn qjs_jit_finish_queued(
        b: *mut std::ffi::c_void,
        f_slot: i32,
        fast_slot: i32,
        frame_bytes: u32,
    );
    pub(crate) fn qjs_jit_set_stack_limit(bytes: u32);
    pub(crate) fn qjs_jit_set_compile_threshold(threshold: u32);
    pub(crate) fn qjs_jit_on_tick();
    fn qjs_jit_throw_stack_overflow(ctx: u32);
    fn qjs_jit_build_backtrace(ctx: u32, sf: u32);
    fn qjs_jit_free_zero(ctx: u32, v: u64);
    fn qjs_jit_get_field_miss(ctx: u32, ic: u32, obj: u64, atom: u32) -> u64;
    fn qjs_jit_put_field_miss(ctx: u32, ic: u32, obj: u64, val: u64, atom: u32) -> i32;
    fn qjs_jit_get_array_el_slow(ctx: u32, obj: u64, idx: u64) -> u64;
    fn qjs_jit_get_array_el2_slow(ctx: u32, obj: u64, idx: u64) -> u64;
    fn qjs_jit_put_array_el_slow(ctx: u32, obj: u64, idx: u64, val: u64) -> i32;
    fn qjs_jit_get_length_slow(ctx: u32, obj: u64) -> u64;
    fn qjs_jit_call_method1_after_add(
        ctx: u32,
        sf: u32,
        pc: u32,
        this_val: u64,
        func_val: u64,
        add_a: u64,
        add_b: u64,
    ) -> u64;
    fn qjs_jit_call(
        ctx: u32,
        sf: u32,
        pc: u32,
        func: u64,
        this_val: u64,
        argc: i32,
        argv: u32,
    ) -> u64;
    fn qjs_jit_call_ctor(
        ctx: u32,
        sf: u32,
        pc: u32,
        func: u64,
        new_target: u64,
        argc: i32,
        argv: u32,
    ) -> u64;
    fn qjs_jit_add_slow(ctx: u32, a: u64, b: u64) -> u64;
    fn qjs_jit_arith_slow(ctx: u32, a: u64, b: u64, op: i32) -> u64;
    fn qjs_jit_rel_slow(ctx: u32, a: u64, b: u64, op: i32) -> u64;
    fn qjs_jit_unary_slow(ctx: u32, a: u64, op: i32) -> u64;
    fn qjs_jit_to_bool_free(ctx: u32, v: u64) -> i32;
    fn qjs_jit_new_object(ctx: u32) -> u64;
    fn qjs_jit_array_from(ctx: u32, argc: i32, argv: u32) -> u64;
    fn qjs_jit_fclosure(ctx: u32, b: u32, cpool_idx: u32, var_refs: u32, sf: u32) -> u64;
    fn qjs_jit_get_var(ctx: u32, atom: u32, flag: i32) -> u64;
    fn qjs_jit_put_var(ctx: u32, atom: u32, val: u64, flag: u32) -> i32;
    fn qjs_jit_define_field(ctx: u32, obj: u64, val: u64, atom: u32) -> i32;
    fn qjs_jit_push_this(ctx: u32, b: u32, this_obj: u64) -> u64;
    fn qjs_jit_empty_string(ctx: u32) -> u64;
    fn qjs_jit_atom_to_value(ctx: u32, atom: u32) -> u64;
    fn qjs_jit_poll_interrupts(ctx: u32) -> i32;
    fn qjs_jit_get_var_ref(ctx: u32, var_refs: u32, idx: u32, check: i32) -> u64;
    fn qjs_jit_put_var_ref(ctx: u32, var_refs: u32, idx: u32, val: u64, check: i32) -> i32;
    fn qjs_jit_close_loc(ctx: u32, b: u32, sf: u32, idx: u32);
    fn qjs_jit_for_of_start(ctx: u32, slots: u32) -> i32;
    fn qjs_jit_for_of_next(ctx: u32, iter_slots: u32, out_val_done: u32) -> i32;
    fn qjs_jit_iter_close(ctx: u32, iter_slots: u32) -> i32;
    fn qjs_jit_delete(ctx: u32, obj: u64, prop: u64) -> u64;
    fn qjs_jit_to_object(ctx: u32, val: u64) -> u64;
    fn qjs_jit_for_in_start(ctx: u32, obj: u64) -> u64;
    fn qjs_jit_for_in_next(ctx: u32, it: u64, out_val_done: u32) -> i32;
    fn qjs_jit_stats(out6: *mut u32);
    fn qjs_jit_deopt_op_count(op: u32) -> u32;
    fn qjs_jit_special_object(ctx: u32, js: u32, arg: u32) -> u64;
    fn qjs_jit_rest(ctx: u32, js: u32, first: u32) -> u64;
    fn qjs_jit_to_propkey(ctx: u32, val: u64) -> u64;
    fn qjs_jit_check_brand(ctx: u32, obj: u64, func: u64) -> i32;
    fn qjs_jit_copy_data_properties(ctx: u32, target: u64, source: u64, excl: u64) -> i32;
    fn qjs_jit_apply(
        ctx: u32,
        sf: u32,
        pc: u32,
        func: u64,
        this_val: u64,
        args_arr: u64,
        magic: u32,
    ) -> u64;
    fn qjs_jit_typeof_is(ctx: u32, val: u64, want_func: i32) -> i32;
    fn qjs_jit_atom_str(ctx: *mut std::ffi::c_void, atom: u32) -> u32;
    fn qjs_jit_materialize_array_iter(ctx: u32, slots: u32) -> i32;
    fn qjs_jit_throw(ctx: u32, val: u64);
    fn qjs_jit_throw_ref_err(ctx: u32, b: u32, idx: u32, kind: i32);
    fn qjs_jit_post_inc_dec(ctx: u32, val: u64, is_dec: i32, out_pair: u32) -> i32;
    fn qjs_jit_free_val(ctx: u32, v: u64);
    fn qjs_jit_exc_close_iter(ctx: u32, sf: u32, pc: u32, iter: u64, next: u64);
    fn qjs_jit_make_template_shape(
        ctx: *mut std::ffi::c_void,
        b: *mut std::ffi::c_void,
        atoms: *const u32,
        count: u32,
    ) -> u32;
    fn qjs_jit_new_object_shape(ctx: u32, sh: u32) -> u64;
    fn qjs_jit_math_hint(ctx: *mut std::ffi::c_void, atom: u32) -> i32;
}

// Exported thin wrappers from `js_guest.wasm` so the host passes them to JIT chunks under `"e"`.
#[no_mangle]
pub extern "C" fn jit_new_object_shape(ctx: u32, sh: u32) -> u64 {
    unsafe { qjs_jit_new_object_shape(ctx, sh) }
}
#[no_mangle]
pub extern "C" fn jit_exc_close_iter(ctx: u32, sf: u32, pc: u32, iter: u64, next: u64) {
    unsafe { qjs_jit_exc_close_iter(ctx, sf, pc, iter, next) }
}
#[no_mangle]
pub extern "C" fn jit_free_val(ctx: u32, v: u64) {
    unsafe { qjs_jit_free_val(ctx, v) }
}
#[no_mangle]
pub extern "C" fn jit_materialize_array_iter(ctx: u32, slots: u32) -> i32 {
    unsafe { qjs_jit_materialize_array_iter(ctx, slots) }
}
#[no_mangle]
pub extern "C" fn jit_throw(ctx: u32, val: u64) {
    unsafe { qjs_jit_throw(ctx, val) }
}
#[no_mangle]
pub extern "C" fn jit_throw_ref_err(ctx: u32, b: u32, idx: u32, kind: i32) {
    unsafe { qjs_jit_throw_ref_err(ctx, b, idx, kind) }
}
#[no_mangle]
pub extern "C" fn jit_post_inc_dec(ctx: u32, val: u64, is_dec: i32, out_pair: u32) -> i32 {
    unsafe { qjs_jit_post_inc_dec(ctx, val, is_dec, out_pair) }
}
#[no_mangle]
pub extern "C" fn jit_throw_stack_overflow(ctx: u32) {
    unsafe { qjs_jit_throw_stack_overflow(ctx) }
}
#[no_mangle]
pub extern "C" fn jit_build_backtrace(ctx: u32, sf: u32) {
    unsafe { qjs_jit_build_backtrace(ctx, sf) }
}
#[no_mangle]
pub extern "C" fn jit_special_object(ctx: u32, js: u32, arg: u32) -> u64 {
    unsafe { qjs_jit_special_object(ctx, js, arg) }
}
#[no_mangle]
pub extern "C" fn jit_rest(ctx: u32, js: u32, first: u32) -> u64 {
    unsafe { qjs_jit_rest(ctx, js, first) }
}
#[no_mangle]
pub extern "C" fn jit_to_propkey(ctx: u32, val: u64) -> u64 {
    unsafe { qjs_jit_to_propkey(ctx, val) }
}
#[no_mangle]
pub extern "C" fn jit_check_brand(ctx: u32, obj: u64, func: u64) -> i32 {
    unsafe { qjs_jit_check_brand(ctx, obj, func) }
}
#[no_mangle]
pub extern "C" fn jit_copy_data_properties(ctx: u32, target: u64, source: u64, excl: u64) -> i32 {
    unsafe { qjs_jit_copy_data_properties(ctx, target, source, excl) }
}
#[no_mangle]
pub extern "C" fn jit_apply(
    ctx: u32,
    sf: u32,
    pc: u32,
    func: u64,
    this_val: u64,
    args_arr: u64,
    magic: u32,
) -> u64 {
    unsafe { qjs_jit_apply(ctx, sf, pc, func, this_val, args_arr, magic) }
}
#[no_mangle]
pub extern "C" fn jit_typeof_is(ctx: u32, val: u64, want_func: i32) -> i32 {
    unsafe { qjs_jit_typeof_is(ctx, val, want_func) }
}
#[no_mangle]
pub extern "C" fn jit_stat(which: u32) -> u32 {
    if which == 6 {
        return COMBINED.with(|c| c.borrow().entries.len() as u32);
    }
    if which == 7 {
        return COMBINED.with(|c| c.borrow().last_wasm_bytes as u32);
    }
    if which == 8 {
        return COMBINED.with(|c| c.borrow().total_specialized_sites as u32);
    }
    if which == 9 {
        return COMBINED.with(|c| c.borrow().total_rebuilds as u32);
    }
    let mut s = [0u32; 6];
    unsafe { qjs_jit_stats(s.as_mut_ptr()) };
    s.get(which as usize).copied().unwrap_or(0)
}
#[no_mangle]
pub extern "C" fn jit_deopt_op(op: u32) -> u32 {
    unsafe { qjs_jit_deopt_op_count(op) }
}
#[no_mangle]
pub extern "C" fn jit_free_zero(ctx: u32, v: u64) {
    unsafe { qjs_jit_free_zero(ctx, v) }
}
#[no_mangle]
pub extern "C" fn jit_get_field_miss(ctx: u32, ic: u32, obj: u64, atom: u32) -> u64 {
    unsafe { qjs_jit_get_field_miss(ctx, ic, obj, atom) }
}
#[no_mangle]
pub extern "C" fn jit_put_field_miss(ctx: u32, ic: u32, obj: u64, val: u64, atom: u32) -> i32 {
    unsafe { qjs_jit_put_field_miss(ctx, ic, obj, val, atom) }
}
#[no_mangle]
pub extern "C" fn jit_get_array_el_slow(ctx: u32, obj: u64, idx: u64) -> u64 {
    unsafe { qjs_jit_get_array_el_slow(ctx, obj, idx) }
}
#[no_mangle]
pub extern "C" fn jit_get_array_el2_slow(ctx: u32, obj: u64, idx: u64) -> u64 {
    unsafe { qjs_jit_get_array_el2_slow(ctx, obj, idx) }
}
#[no_mangle]
pub extern "C" fn jit_put_array_el_slow(ctx: u32, obj: u64, idx: u64, val: u64) -> i32 {
    unsafe { qjs_jit_put_array_el_slow(ctx, obj, idx, val) }
}
#[no_mangle]
pub extern "C" fn jit_get_length_slow(ctx: u32, obj: u64) -> u64 {
    unsafe { qjs_jit_get_length_slow(ctx, obj) }
}
#[no_mangle]
pub extern "C" fn jit_call_method1_after_add(
    ctx: u32,
    sf: u32,
    pc: u32,
    this_val: u64,
    func_val: u64,
    add_a: u64,
    add_b: u64,
) -> u64 {
    unsafe { qjs_jit_call_method1_after_add(ctx, sf, pc, this_val, func_val, add_a, add_b) }
}
#[no_mangle]
pub extern "C" fn jit_call(
    ctx: u32,
    sf: u32,
    pc: u32,
    func: u64,
    this_val: u64,
    argc: i32,
    argv: u32,
) -> u64 {
    unsafe { qjs_jit_call(ctx, sf, pc, func, this_val, argc, argv) }
}
#[no_mangle]
pub extern "C" fn jit_call_ctor(
    ctx: u32,
    sf: u32,
    pc: u32,
    func: u64,
    new_target: u64,
    argc: i32,
    argv: u32,
) -> u64 {
    unsafe { qjs_jit_call_ctor(ctx, sf, pc, func, new_target, argc, argv) }
}
#[no_mangle]
pub extern "C" fn jit_add_slow(ctx: u32, a: u64, b: u64) -> u64 {
    unsafe { qjs_jit_add_slow(ctx, a, b) }
}
#[no_mangle]
pub extern "C" fn jit_arith_slow(ctx: u32, a: u64, b: u64, op: i32) -> u64 {
    unsafe { qjs_jit_arith_slow(ctx, a, b, op) }
}
#[no_mangle]
pub extern "C" fn jit_rel_slow(ctx: u32, a: u64, b: u64, op: i32) -> u64 {
    unsafe { qjs_jit_rel_slow(ctx, a, b, op) }
}
#[no_mangle]
pub extern "C" fn jit_unary_slow(ctx: u32, a: u64, op: i32) -> u64 {
    unsafe { qjs_jit_unary_slow(ctx, a, op) }
}
#[no_mangle]
pub extern "C" fn jit_to_bool_free(ctx: u32, v: u64) -> i32 {
    unsafe { qjs_jit_to_bool_free(ctx, v) }
}
#[no_mangle]
pub extern "C" fn jit_new_object(ctx: u32) -> u64 {
    unsafe { qjs_jit_new_object(ctx) }
}
#[no_mangle]
pub extern "C" fn jit_array_from(ctx: u32, argc: i32, argv: u32) -> u64 {
    unsafe { qjs_jit_array_from(ctx, argc, argv) }
}
#[no_mangle]
pub extern "C" fn jit_fclosure(ctx: u32, b: u32, cpool_idx: u32, var_refs: u32, sf: u32) -> u64 {
    unsafe { qjs_jit_fclosure(ctx, b, cpool_idx, var_refs, sf) }
}
#[no_mangle]
pub extern "C" fn jit_get_var(ctx: u32, atom: u32, flag: i32) -> u64 {
    unsafe { qjs_jit_get_var(ctx, atom, flag) }
}
#[no_mangle]
pub extern "C" fn jit_put_var(ctx: u32, atom: u32, val: u64, flag: u32) -> i32 {
    unsafe { qjs_jit_put_var(ctx, atom, val, flag) }
}
#[no_mangle]
pub extern "C" fn jit_define_field(ctx: u32, obj: u64, val: u64, atom: u32) -> i32 {
    unsafe { qjs_jit_define_field(ctx, obj, val, atom) }
}
#[no_mangle]
pub extern "C" fn jit_push_this(ctx: u32, b: u32, this_obj: u64) -> u64 {
    unsafe { qjs_jit_push_this(ctx, b, this_obj) }
}
#[no_mangle]
pub extern "C" fn jit_empty_string(ctx: u32) -> u64 {
    unsafe { qjs_jit_empty_string(ctx) }
}
#[no_mangle]
pub extern "C" fn jit_atom_to_value(ctx: u32, atom: u32) -> u64 {
    unsafe { qjs_jit_atom_to_value(ctx, atom) }
}
#[no_mangle]
pub extern "C" fn jit_poll_interrupts(ctx: u32) -> i32 {
    unsafe { qjs_jit_poll_interrupts(ctx) }
}
#[no_mangle]
pub extern "C" fn jit_get_var_ref(ctx: u32, var_refs: u32, idx: u32, check: i32) -> u64 {
    unsafe { qjs_jit_get_var_ref(ctx, var_refs, idx, check) }
}
#[no_mangle]
pub extern "C" fn jit_put_var_ref(ctx: u32, var_refs: u32, idx: u32, val: u64, check: i32) -> i32 {
    unsafe { qjs_jit_put_var_ref(ctx, var_refs, idx, val, check) }
}
#[no_mangle]
pub extern "C" fn jit_close_loc(ctx: u32, b: u32, sf: u32, idx: u32) {
    unsafe { qjs_jit_close_loc(ctx, b, sf, idx) }
}
#[no_mangle]
pub extern "C" fn jit_for_of_start(ctx: u32, slots: u32) -> i32 {
    unsafe { qjs_jit_for_of_start(ctx, slots) }
}
#[no_mangle]
pub extern "C" fn jit_for_of_next(ctx: u32, iter_slots: u32, out_val_done: u32) -> i32 {
    unsafe { qjs_jit_for_of_next(ctx, iter_slots, out_val_done) }
}
#[no_mangle]
pub extern "C" fn jit_iter_close(ctx: u32, iter_slots: u32) -> i32 {
    unsafe { qjs_jit_iter_close(ctx, iter_slots) }
}
#[no_mangle]
pub extern "C" fn jit_delete(ctx: u32, obj: u64, prop: u64) -> u64 {
    unsafe { qjs_jit_delete(ctx, obj, prop) }
}
#[no_mangle]
pub extern "C" fn jit_to_object(ctx: u32, val: u64) -> u64 {
    unsafe { qjs_jit_to_object(ctx, val) }
}
#[no_mangle]
pub extern "C" fn jit_for_in_start(ctx: u32, obj: u64) -> u64 {
    unsafe { qjs_jit_for_in_start(ctx, obj) }
}
#[no_mangle]
pub extern "C" fn jit_for_in_next(ctx: u32, it: u64, out_val_done: u32) -> i32 {
    unsafe { qjs_jit_for_in_next(ctx, it, out_val_done) }
}

// ============================================================================
// NaN-boxing constants (wasm32 JS_NAN_BOXING = 1)
// ============================================================================
const JS_FALSE: u64 = 0x0000_0001_0000_0000;
const JS_TRUE: u64 = 0x0000_0001_0000_0001;
const JS_NULL: u64 = 0x0000_0002_0000_0000;
const JS_UNDEFINED: u64 = 0x0000_0003_0000_0000;
const JS_UNINITIALIZED: u64 = 0x0000_0004_0000_0000;
const TAG_CATCH_OFFSET: u32 = 5;
const JS_CATCH_OFFSET_0: u64 = 0x0000_0005_0000_0000;
const JS_EXCEPTION: u64 = 0x0000_0006_0000_0000;
const REFCOUNT_MIN: u64 = 0xffff_fff7_0000_0000;
const TAG_OBJECT: u32 = 0xffff_ffff;
const TAG_STRING: u32 = 0xffff_fff9;
const FLOAT64_ADDEND_HI: u64 = 0x7ff8_000a_0000_0000;
const JS_NAN_VAL: u64 = 0xffff_fff6_0000_0000;

// ============================================================================
// Wasm binary encoding helpers
// ============================================================================
const I32: u8 = 0x7f;
const I64: u8 = 0x7e;
const F64: u8 = 0x7c;
const VOID: u8 = 0x40;

fn push_u32(out: &mut Vec<u8>, mut v: u32) {
    loop {
        let mut b = (v & 0x7f) as u8;
        v >>= 7;
        if v != 0 {
            b |= 0x80;
        }
        out.push(b);
        if v == 0 {
            break;
        }
    }
}

fn push_i32(out: &mut Vec<u8>, mut v: i32) {
    loop {
        let b = (v & 0x7f) as u8;
        v >>= 7;
        let done = (v == 0 && (b & 0x40) == 0) || (v == -1 && (b & 0x40) != 0);
        out.push(if done { b } else { b | 0x80 });
        if done {
            break;
        }
    }
}

fn push_i64(out: &mut Vec<u8>, mut v: i64) {
    loop {
        let b = (v & 0x7f) as u8;
        v >>= 7;
        let done = (v == 0 && (b & 0x40) == 0) || (v == -1 && (b & 0x40) != 0);
        out.push(if done { b } else { b | 0x80 });
        if done {
            break;
        }
    }
}

fn push_str(out: &mut Vec<u8>, s: &str) {
    push_u32(out, s.len() as u32);
    out.extend_from_slice(s.as_bytes());
}

fn push_section(out: &mut Vec<u8>, id: u8, body: &[u8]) {
    out.push(id);
    push_u32(out, body.len() as u32);
    out.extend_from_slice(body);
}

// Import function indices (must match IMPORTS array order!)
const FN_FREE_ZERO: u32 = 0;
const FN_GET_FIELD_MISS: u32 = 1;
const FN_PUT_FIELD_MISS: u32 = 2;
const FN_GET_ARRAY_EL_SLOW: u32 = 3;
const FN_GET_ARRAY_EL2_SLOW: u32 = 4;
const FN_PUT_ARRAY_EL_SLOW: u32 = 5;
const FN_GET_LENGTH_SLOW: u32 = 6;
const FN_CALL_METHOD1_ADD: u32 = 7;
const FN_CALL: u32 = 8;
const FN_CALL_CTOR: u32 = 9;
const FN_ADD_SLOW: u32 = 10;
const FN_ARITH_SLOW: u32 = 11;
const FN_REL_SLOW: u32 = 12;
const FN_UNARY_SLOW: u32 = 13;
const FN_TO_BOOL_FREE: u32 = 14;
const FN_NEW_OBJECT: u32 = 15;
const FN_ARRAY_FROM: u32 = 16;
const FN_FCLOSURE: u32 = 17;
const FN_GET_VAR: u32 = 18;
const FN_PUT_VAR: u32 = 19;
const FN_DEFINE_FIELD: u32 = 20;
const FN_PUSH_THIS: u32 = 21;
const FN_EMPTY_STRING: u32 = 22;
const FN_ATOM_TO_VALUE: u32 = 23;
const FN_POLL_INTERRUPTS: u32 = 24;
const FN_GET_VAR_REF: u32 = 25;
const FN_PUT_VAR_REF: u32 = 26;
const FN_CLOSE_LOC: u32 = 27;
const FN_FOR_OF_START: u32 = 28;
const FN_FOR_OF_NEXT: u32 = 29;
const FN_ITER_CLOSE: u32 = 30;
const FN_DELETE: u32 = 31;
const FN_TO_OBJECT: u32 = 32;
const FN_FOR_IN_START: u32 = 33;
const FN_FOR_IN_NEXT: u32 = 34;
const FN_SPECIAL_OBJECT: u32 = 35;
const FN_REST: u32 = 36;
const FN_TO_PROPKEY: u32 = 37;
const FN_CHECK_BRAND: u32 = 38;
const FN_COPY_DATA_PROPS: u32 = 39;
const FN_APPLY: u32 = 40;
const FN_TYPEOF_IS: u32 = 41;
const FN_THROW_STACK_OVERFLOW: u32 = 42;
const FN_BUILD_BACKTRACE: u32 = 43;
const FN_MATERIALIZE_ARRAY_ITER: u32 = 44;
const FN_THROW: u32 = 45;
const FN_THROW_REF_ERR: u32 = 46;
const FN_POST_INC_DEC: u32 = 47;
const FN_FREE_VAL: u32 = 48;
const FN_EXC_CLOSE_ITER: u32 = 49;
const FN_NEW_OBJECT_SHAPE: u32 = 50;
const NUM_IMPORTS: u32 = 51;

const SIG_FAST_BASE: u32 = 27; // 27..=31 for fast_0..=fast_4
const SIG_F64_F64: u32 = 37;
const SIG_F64_F64_F64: u32 = 38;

// Signature table
const SIGS: &[(&[u8], &[u8])] = &[
    (&[I32, I32], &[I32]), // 0: (i32, i32) -> i32  [entry f, for_of_start/close]
    (&[I32, I64], &[]),    // 1: [free_zero]
    (&[I32, I32, I64, I32], &[I64]), // 2: [get_field_miss]
    (&[I32, I32, I64, I64, I32], &[I32]), // 3: [put_field_miss]
    (&[I32, I64, I64], &[I64]), // 4: [get_array_el_slow, add_slow, delete]
    (&[I32, I64, I64, I64], &[I32]), // 5: [put_array_el_slow, copy_data_props]
    (&[I32, I64], &[I64]), // 6: [get_length_slow, to_object, for_in_start, to_propkey]
    (&[I32, I32, I32, I64, I64, I64, I64], &[I64]), // 7: [call_method1_after_add]
    (&[I32, I32, I32, I64, I64, I32, I32], &[I64]), // 8: [call, call_ctor]
    (&[I32, I64, I64, I32], &[I64]), // 9: [arith_slow, rel_slow]
    (&[I32, I64, I32], &[I64]), // 10: [unary_slow]
    (&[I32, I64], &[I32]), // 11: [to_bool_free]
    (&[I32], &[I64]),      // 12: [new_object, empty_string]
    (&[I32, I32, I32], &[I64]), // 13: [array_from, get_var, special_object, rest]
    (&[I32, I32, I32, I32, I32], &[I64]), // 14: [fclosure]
    (&[I32, I32, I64, I32], &[I32]), // 15: [put_var]
    (&[I32, I64, I64, I32], &[I32]), // 16: [define_field]
    (&[I32, I32, I64], &[I64]), // 17: [push_this]
    (&[I32, I32], &[I64]), // 18: [atom_to_value]
    (&[I32], &[I32]),      // 19: [poll_interrupts]
    (&[I32, I32, I32, I32], &[I64]), // 20: [get_var_ref]
    (&[I32, I32, I32, I64, I32], &[I32]), // 21: [put_var_ref]
    (&[I32, I32, I32, I32], &[]), // 22: [close_loc]
    (&[I32, I32, I32], &[I32]), // 23: [for_of_next]
    (&[I32, I64, I32], &[I32]), // 24: [for_in_next, typeof_is]
    (&[I32, I64, I64], &[I32]), // 25: [check_brand]
    (&[I32, I32, I32, I64, I64, I64, I32], &[I64]), // 26: [apply]
    (&[I32, I64, I64], &[I64]), // 27: fast_0(ctx, func, this) -> val
    (&[I32, I64, I64, I64], &[I64]), // 28: fast_1
    (&[I32, I64, I64, I64, I64], &[I64]), // 29: fast_2
    (&[I32, I64, I64, I64, I64, I64], &[I64]), // 30: fast_3
    (&[I32, I64, I64, I64, I64, I64, I64], &[I64]), // 31: fast_4
    (&[I32], &[]),         // 32: [throw_stack_overflow]
    (&[I32, I32], &[]),    // 33: [build_backtrace]
    (&[I32, I64, I32, I32], &[I32]), // 34: [post_inc_dec]
    (&[I32, I64, I64, I64, I64, I64, I64, I64, I64], &[I64]), // 35: fast_6
    (&[I32, I32, I32, I64, I64], &[]), // 36: [exc_close_iter]
    (&[F64], &[F64]),      // 37: [f64 -> f64 (Math.*)]
    (&[F64, F64], &[F64]), // 38: [f64, f64 -> f64 (Math.atan2/pow)]
];

const IMPORTS: &[(&str, u32)] = &[
    ("jit_free_zero", 1),
    ("jit_get_field_miss", 2),
    ("jit_put_field_miss", 3),
    ("jit_get_array_el_slow", 4),
    ("jit_get_array_el2_slow", 4),
    ("jit_put_array_el_slow", 5),
    ("jit_get_length_slow", 6),
    ("jit_call_method1_after_add", 7),
    ("jit_call", 8),
    ("jit_call_ctor", 8),
    ("jit_add_slow", 4),
    ("jit_arith_slow", 9),
    ("jit_rel_slow", 9),
    ("jit_unary_slow", 10),
    ("jit_to_bool_free", 11),
    ("jit_new_object", 12),
    ("jit_array_from", 13),
    ("jit_fclosure", 14),
    ("jit_get_var", 13),
    ("jit_put_var", 15),
    ("jit_define_field", 16),
    ("jit_push_this", 17),
    ("jit_empty_string", 12),
    ("jit_atom_to_value", 18),
    ("jit_poll_interrupts", 19),
    ("jit_get_var_ref", 20),
    ("jit_put_var_ref", 21),
    ("jit_close_loc", 22),
    ("jit_for_of_start", 0),
    ("jit_for_of_next", 23),
    ("jit_iter_close", 0),
    ("jit_delete", 4),
    ("jit_to_object", 6),
    ("jit_for_in_start", 6),
    ("jit_for_in_next", 24),
    ("jit_special_object", 13),
    ("jit_rest", 13),
    ("jit_to_propkey", 6),
    ("jit_check_brand", 25),
    ("jit_copy_data_properties", 5),
    ("jit_apply", 26),
    ("jit_typeof_is", 24),
    ("jit_throw_stack_overflow", 32),
    ("jit_build_backtrace", 33),
    ("jit_materialize_array_iter", 0),
    ("jit_throw", 1),
    ("jit_throw_ref_err", 22),
    ("jit_post_inc_dec", 34),
    ("jit_free_val", 1),
    ("jit_exc_close_iter", 36),
    ("jit_new_object_shape", 18),
];

// Fixed index of the shared cold refcount-decrement helper inside every compiled module
// (always defined first, right after imports, so all compiled function bodies are position-independent).
const FN_FREE_RC: u32 = NUM_IMPORTS;

fn emit_free_rc_body() -> Vec<u8> {
    // params: 0=ctx(i32), 1=v(i64) [caller already checked v >= REFCOUNT_MIN]
    // locals: 2=p(i32), 3=rc(i32)
    let mut c = Vec::with_capacity(48);
    push_u32(&mut c, 1);
    push_u32(&mut c, 2);
    c.push(I32);
    c.push(0x20);
    push_u32(&mut c, 1);
    c.push(0xa7);
    c.push(0x41);
    push_i32(&mut c, -4);
    c.push(0x6a);
    c.push(0x22);
    push_u32(&mut c, 2);
    c.push(0x20);
    push_u32(&mut c, 2);
    c.push(0x28);
    c.push(2);
    push_u32(&mut c, 0);
    c.push(0x41);
    push_i32(&mut c, 1);
    c.push(0x6b);
    c.push(0x22);
    push_u32(&mut c, 3);
    c.push(0x36);
    c.push(2);
    push_u32(&mut c, 0);
    c.push(0x20);
    push_u32(&mut c, 3);
    c.push(0x41);
    push_i32(&mut c, 0);
    c.push(0x4c); // i32.le_s
    c.push(0x04);
    c.push(VOID);
    c.push(0x20);
    push_u32(&mut c, 0);
    c.push(0x20);
    push_u32(&mut c, 1);
    c.push(0x10);
    push_u32(&mut c, FN_FREE_ZERO);
    c.push(0x0b); // end if rc<=0
    c.push(0x0b); // end fn
    c
}

struct WasmBuf {
    code: Vec<u8>,
    layout: JitLayout,
    info: JitFnInfo,
    is_fast: bool,
    for_of_depths: Vec<usize>,
    max_exc_depth: usize,
    block_depth: u32,
    // Local indices (computed from shift = 0 for `f`, 1 + fast_arity for `g`)
    l_ctx: u32,
    l_js: u32,
    l_func: u32,
    l_this: u32,
    l_var_buf: u32,
    l_arg_buf: u32,
    l_stack_buf: u32,
    l_sf: u32,
    l_bb: u32,
    l_t0: u32,
    l_t1: u32,
    l_t2: u32,
    l_t3: u32,
    l_v0: u32,
    l_v1: u32,
    l_v2: u32,
    l_v3: u32,
    stack_base: u32,
    var_base: u32,
    f0: u32,
    f1: u32,
    frame_bytes: u32,
}

impl WasmBuf {
    fn new(layout: JitLayout, info: JitFnInfo, is_fast: bool, for_of_depths: Vec<usize>) -> Self {
        let shift = if is_fast { 1 + info.arg_count } else { 0 };
        let stack_base = 15 + shift;
        let var_base = stack_base + info.stack_size;
        let f0 = if is_fast {
            var_base + info.var_count
        } else {
            var_base
        };
        let f1 = f0 + 1;
        let frame_bytes = 176 + 9 * (f1 + 1);
        Self {
            code: Vec::with_capacity(info.bc_len as usize * 6 + 256),
            layout,
            info,
            is_fast,
            for_of_depths,
            max_exc_depth: 0,
            block_depth: 0,
            l_ctx: 0,
            l_js: 1,
            l_func: 1,
            l_this: 2,
            l_var_buf: 2 + shift,
            l_arg_buf: 3 + shift,
            l_stack_buf: 4 + shift,
            l_sf: 5 + shift,
            l_bb: 6 + shift,
            l_t0: 7 + shift,
            l_t1: 8 + shift,
            l_t2: 9 + shift,
            l_t3: 10 + shift,
            l_v0: 11 + shift,
            l_v1: 12 + shift,
            l_v2: 13 + shift,
            l_v3: 14 + shift,
            stack_base,
            var_base,
            f0,
            f1,
            frame_bytes,
        }
    }

    fn op(&mut self, b: u8) {
        self.code.push(b);
    }
    fn local_get(&mut self, idx: u32) {
        self.op(0x20);
        push_u32(&mut self.code, idx);
    }
    fn local_set(&mut self, idx: u32) {
        self.op(0x21);
        push_u32(&mut self.code, idx);
    }
    fn local_tee(&mut self, idx: u32) {
        self.op(0x22);
        push_u32(&mut self.code, idx);
    }
    fn i32_const(&mut self, v: i32) {
        self.op(0x41);
        push_i32(&mut self.code, v);
    }
    fn u32_const(&mut self, v: u32) {
        self.i32_const(v as i32);
    }
    fn i64_const(&mut self, v: u64) {
        self.op(0x42);
        push_i64(&mut self.code, v as i64);
    }
    fn i32_load(&mut self, off: u32) {
        self.op(0x28);
        self.op(2);
        push_u32(&mut self.code, off);
    }
    fn i64_load(&mut self, off: u32) {
        self.op(0x29);
        self.op(2);
        push_u32(&mut self.code, off);
    }
    fn i32_load8_u(&mut self, off: u32) {
        self.op(0x2d);
        self.op(0);
        push_u32(&mut self.code, off);
    }
    fn i32_load16_u(&mut self, off: u32) {
        self.op(0x2f);
        self.op(1);
        push_u32(&mut self.code, off);
    }
    fn i32_store(&mut self, off: u32) {
        self.op(0x36);
        self.op(2);
        push_u32(&mut self.code, off);
    }
    fn i32_store8(&mut self, off: u32) {
        self.op(0x3a);
        self.op(0);
        push_u32(&mut self.code, off);
    }
    fn i64_store(&mut self, off: u32) {
        self.op(0x37);
        self.op(2);
        push_u32(&mut self.code, off);
    }
    fn call(&mut self, idx: u32) {
        self.op(0x10);
        push_u32(&mut self.code, idx);
    }
    fn call_indirect(&mut self, type_idx: u32) {
        self.op(0x11);
        push_u32(&mut self.code, type_idx);
        push_u32(&mut self.code, 0); // table 0
    }
    fn block(&mut self, ty: u8) {
        self.op(0x02);
        self.op(ty);
        self.block_depth += 1;
    }
    fn loop_(&mut self, ty: u8) {
        self.op(0x03);
        self.op(ty);
        self.block_depth += 1;
    }
    fn if_(&mut self, ty: u8) {
        self.op(0x04);
        self.op(ty);
        self.block_depth += 1;
    }
    fn else_(&mut self) {
        self.op(0x05);
    }
    fn end(&mut self) {
        self.op(0x0b);
        self.block_depth -= 1;
    }
    fn br(&mut self, depth: u32) {
        self.op(0x0c);
        push_u32(&mut self.code, depth);
    }
    fn br_if(&mut self, depth: u32) {
        self.op(0x0d);
        push_u32(&mut self.code, depth);
    }
    fn ret(&mut self) {
        self.op(0x0f);
    }
    fn slot(&self, d: usize) -> u32 {
        self.stack_base + d as u32
    }
    fn var_local(&self, idx: u32) -> u32 {
        self.var_base + idx
    }
    fn arg_local(&self, idx: u32) -> u32 {
        3 + idx
    }

    fn emit_load_var(&mut self, idx: u32) {
        if self.is_fast {
            self.local_get(self.var_local(idx));
        } else {
            self.local_get(self.l_var_buf);
            self.i64_load(idx * 8);
        }
    }
    fn emit_store_var(&mut self, idx: u32, val_local: u32) {
        if self.is_fast {
            self.local_get(val_local);
            self.local_set(self.var_local(idx));
        } else {
            self.local_get(self.l_var_buf);
            self.local_get(val_local);
            self.i64_store(idx * 8);
        }
    }
    fn emit_store_var_const(&mut self, idx: u32, val: u64) {
        if self.is_fast {
            self.i64_const(val);
            self.local_set(self.var_local(idx));
        } else {
            self.local_get(self.l_var_buf);
            self.i64_const(val);
            self.i64_store(idx * 8);
        }
    }
    fn emit_load_arg(&mut self, idx: u32) {
        if self.is_fast {
            self.local_get(self.arg_local(idx));
        } else {
            self.local_get(self.l_arg_buf);
            self.i64_load(idx * 8);
        }
    }
    fn emit_store_arg(&mut self, idx: u32, val_local: u32) {
        if self.is_fast {
            self.local_get(val_local);
            self.local_set(self.arg_local(idx));
        } else {
            self.local_get(self.l_arg_buf);
            self.local_get(val_local);
            self.i64_store(idx * 8);
        }
    }
    fn emit_load_this(&mut self) {
        if self.is_fast {
            self.local_get(self.l_this);
        } else {
            self.local_get(self.l_js);
            self.i64_load(self.layout.off_js_this_obj);
        }
    }
    fn emit_load_var_refs(&mut self) {
        if self.is_fast {
            self.local_get(self.l_func);
            self.op(0xa7); // i32.wrap_i64
            self.i32_load(self.layout.off_obj_func_var_refs);
        } else {
            self.local_get(self.l_js);
            self.i32_load(self.layout.off_js_var_refs);
        }
    }

    // Inline `JS_DupValue(val)` where val is in `val_local` (uses l_t0).
    fn emit_dup(&mut self, val_local: u32) {
        self.local_get(val_local);
        self.i64_const(REFCOUNT_MIN);
        self.op(0x5a); // i64.ge_u
        self.if_(VOID);
        self.local_get(val_local);
        self.op(0xa7); // i32.wrap_i64
        self.i32_const(-4);
        self.op(0x6a); // i32.add
        self.local_tee(self.l_t0);
        self.local_get(self.l_t0);
        self.i32_load(0);
        self.i32_const(1);
        self.op(0x6a);
        self.i32_store(0);
        self.end();
    }

    // Inline refcount guard + cold module-local dec-and-free helper (zero calls for ints/floats/bools!).
    fn emit_free(&mut self, val_local: u32) {
        self.local_get(val_local);
        self.i64_const(REFCOUNT_MIN);
        self.op(0x5a); // i64.ge_u
        self.if_(VOID);
        self.local_get(self.l_ctx);
        self.local_get(val_local);
        self.call(FN_FREE_RC);
        self.end();
    }

    fn emit_free_cold(&mut self, val_local: u32) {
        self.local_get(self.l_ctx);
        self.local_get(val_local);
        self.call(FN_FREE_VAL);
    }

    fn emit_fast_pop_frame(&mut self) {
        for i in 0..self.info.arg_count {
            let a = self.arg_local(i);
            self.emit_free(a);
        }
        for i in 0..self.info.var_count {
            let v = self.var_local(i);
            self.emit_free(v);
        }
        // rt->current_stack_frame = sf->prev_frame
        self.local_get(self.l_ctx);
        self.i32_load(self.layout.off_ctx_rt);
        self.local_get(self.l_sf);
        self.i32_load(self.layout.off_sf_prev);
        self.i32_store(self.layout.off_rt_cur_sf);
        // jit_fast_top--
        self.u32_const(self.layout.fast_top_addr);
        self.u32_const(self.layout.fast_top_addr);
        self.i32_load(0);
        self.i32_const(1);
        self.op(0x6b);
        self.i32_store(0);
        // jit_stack_rem += frame_bytes
        self.u32_const(self.layout.stack_rem_addr);
        self.u32_const(self.layout.stack_rem_addr);
        self.i32_load(0);
        self.u32_const(self.frame_bytes);
        self.op(0x6a);
        self.i32_store(0);
    }

    fn spill_stack(&mut self, depth: usize) {
        for i in 0..depth {
            self.local_get(self.l_stack_buf);
            self.local_get(self.slot(i));
            self.i64_store((i * 8) as u32);
        }
    }

    fn emit_done(&mut self, ret_local: u32, depth: usize) {
        if self.is_fast {
            self.local_get(ret_local);
            self.local_set(self.l_v3);
            for i in 0..depth {
                let s = self.slot(i);
                self.emit_free(s);
            }
            self.br(self.block_depth - 1); // -> $epilogue
        } else {
            self.spill_stack(depth);
            self.local_get(self.l_js);
            self.local_get(ret_local);
            self.i64_store(self.layout.off_js_out_val);
            self.local_get(self.l_js);
            self.local_get(self.l_stack_buf);
            if depth > 0 {
                self.u32_const((depth * 8) as u32);
                self.op(0x6a);
            }
            self.i32_store(self.layout.off_js_out_sp);
            self.i32_const(0);
            self.ret();
        }
    }

    fn emit_exception(&mut self, pc_after: usize, depth: usize) {
        let pc_ptr = self.info.bc_buf as u32 + pc_after as u32;
        if depth > self.max_exc_depth {
            self.max_exc_depth = depth;
        }
        self.u32_const(pc_ptr);
        self.local_set(self.l_t3);
        self.u32_const(depth as u32);
        self.local_set(self.l_t2);
        self.br(self.block_depth - 2); // -> shared $exc
    }

    fn emit_deopt(&mut self, pc_at: usize, depth: usize) {
        debug_assert!(!self.is_fast, "fast entry must never emit deopt");
        self.spill_stack(depth);
        let for_of_depths: Vec<usize> = self
            .for_of_depths
            .iter()
            .copied()
            .filter(|&b| b + 2 < depth)
            .collect();
        for b in for_of_depths {
            self.local_get(self.slot(b + 1));
            self.i64_const(32);
            self.op(0x88);
            self.op(0xa7);
            self.u32_const(TAG_CATCH_OFFSET);
            self.op(0x46);
            self.if_(VOID);
            self.local_get(self.l_ctx);
            self.local_get(self.l_stack_buf);
            if b > 0 {
                self.u32_const((b * 8) as u32);
                self.op(0x6a);
            }
            self.call(FN_MATERIALIZE_ARRAY_ITER);
            self.op(0x1a); // drop
            self.end();
        }
        self.local_get(self.l_js);
        self.u32_const(self.info.bc_buf as u32 + pc_at as u32);
        self.i32_store(self.layout.off_js_out_pc);
        self.local_get(self.l_js);
        self.local_get(self.l_stack_buf);
        if depth > 0 {
            self.u32_const((depth * 8) as u32);
            self.op(0x6a);
        }
        self.i32_store(self.layout.off_js_out_sp);
        self.i32_const(2);
        self.ret();
    }

    fn emit_check_exc(&mut self, val_local: u32, pc_after: usize, depth: usize) {
        self.local_get(val_local);
        self.i64_const(JS_EXCEPTION);
        self.op(0x51);
        self.if_(VOID);
        self.emit_exception(pc_after, depth);
        self.end();
    }

    fn emit_try_unbox_f64(&mut self, val_local: u32, dst_f64: u32) {
        self.local_get(val_local);
        self.i64_const(32);
        self.op(0x88);
        self.op(0xa7);
        self.local_tee(self.l_t0);
        self.op(0x45);
        self.if_(I32);
        {
            self.local_get(val_local);
            self.op(0xa7);
            self.op(0xb7);
            self.local_set(dst_f64);
            self.i32_const(1);
        }
        self.else_();
        {
            self.local_get(self.l_t0);
            self.i32_const(9);
            self.op(0x6a);
            self.i32_const(17);
            self.op(0x4f);
            self.if_(I32);
            {
                self.local_get(val_local);
                self.i64_const(FLOAT64_ADDEND_HI);
                self.op(0x7c);
                self.op(0xbf);
                self.local_set(dst_f64);
                self.i32_const(1);
            }
            self.else_();
            {
                self.i32_const(0);
            }
            self.end();
        }
        self.end();
    }

    fn emit_box_f64(&mut self, src_f64: u32) {
        self.local_get(src_f64);
        self.op(0xbd);
        self.local_tee(self.l_v3);
        self.i64_const(0x7fff_ffff_ffff_ffff);
        self.op(0x83);
        self.i64_const(0x7ff0_0000_0000_0000);
        self.op(0x56);
        self.if_(I64);
        {
            self.i64_const(JS_NAN_VAL);
        }
        self.else_();
        {
            self.local_get(self.l_v3);
            self.i64_const(FLOAT64_ADDEND_HI);
            self.op(0x7d);
        }
        self.end();
    }

    fn emit_box_bool_from_top(&mut self) {
        self.op(0xad);
        self.i64_const(JS_FALSE);
        self.op(0x84);
    }

    fn emit_to_bool_free(&mut self, val_local: u32, pc_after: usize, depth_after_pop: usize) {
        self.local_get(val_local);
        self.i64_const(0x0000_0001_ffff_ffff);
        self.op(0x58); // i64.le_u
        self.if_(I32);
        {
            self.local_get(val_local);
            self.op(0xa7);
            self.i32_const(0);
            self.op(0x47);
        }
        self.else_();
        {
            self.local_get(val_local);
            self.i64_const(32);
            self.op(0x88);
            self.op(0xa7);
            self.local_tee(self.l_t0);
            self.i32_const(2);
            self.op(0x6b);
            self.i32_const(1);
            self.op(0x4d);
            self.if_(I32);
            {
                self.i32_const(0);
            }
            self.else_();
            {
                self.local_get(self.l_ctx);
                self.local_get(val_local);
                self.call(FN_TO_BOOL_FREE);
                self.local_tee(self.l_t0);
                self.i32_const(0);
                self.op(0x48);
                self.if_(VOID);
                self.emit_exception(pc_after, depth_after_pop);
                self.end();
                self.local_get(self.l_t0);
            }
            self.end();
        }
        self.end();
    }

    fn emit_poll_interrupts(&mut self, pc_after: usize, depth: usize) {
        self.local_get(self.l_ctx);
        self.local_get(self.l_ctx);
        self.i32_load(self.layout.off_ctx_interrupt_counter);
        self.i32_const(1);
        self.op(0x6b);
        self.local_tee(self.l_t0);
        self.i32_store(self.layout.off_ctx_interrupt_counter);
        self.local_get(self.l_t0);
        self.i32_const(0);
        self.op(0x4c);
        self.if_(VOID);
        self.local_get(self.l_sf);
        self.u32_const(self.info.bc_buf as u32 + pc_after as u32);
        self.i32_store(self.layout.off_sf_cur_pc);
        self.local_get(self.l_ctx);
        self.call(FN_POLL_INTERRUPTS);
        self.if_(VOID);
        self.emit_exception(pc_after, depth);
        self.end();
        self.end();
    }

    fn emit_get_field_ic(
        &mut self,
        obj_local: u32,
        ic_addr: u32,
        atom: u32,
        pc_after: usize,
        exc_depth: usize,
    ) {
        // Deduplicated inline IC: fast hits branch to $done; single unified miss path!
        self.block(VOID); // $done (l_v1 = owned result)
        {
            self.block(VOID); // $miss
            {
                self.block(I64); // $hit (unowned value -> dup + br $done)
                {
                    self.local_get(obj_local);
                    self.i64_const(32);
                    self.op(0x88);
                    self.op(0xa7);
                    self.local_tee(self.l_t0);
                    self.u32_const(TAG_OBJECT);
                    self.op(0x46);
                    self.if_(VOID);
                    {
                        self.local_get(obj_local);
                        self.op(0xa7);
                        self.local_tee(self.l_t1);
                        self.i32_load(self.layout.off_obj_shape);
                        self.i64_load(self.layout.off_shape_jit_id);
                        self.u32_const(ic_addr);
                        self.i64_load(0);
                        self.op(0x51);
                        self.if_(VOID);
                        {
                            self.u32_const(ic_addr);
                            self.i32_load(16);
                            self.local_tee(self.l_t2);
                            self.i32_const(1);
                            self.op(0x46);
                            self.if_(VOID);
                            {
                                self.local_get(self.l_t1);
                                self.i32_load(self.layout.off_obj_prop);
                                self.u32_const(ic_addr);
                                self.i32_load(8);
                                self.i32_const(3);
                                self.op(0x74);
                                self.op(0x6a);
                                self.i64_load(0);
                                self.br(3); // -> $hit
                            }
                            self.end();
                            self.local_get(self.l_t2);
                            self.i32_const(2);
                            self.op(0x46);
                            self.u32_const(ic_addr);
                            self.i32_load(12);
                            self.u32_const(self.layout.proto_epoch_addr);
                            self.i32_load(0);
                            self.op(0x46);
                            self.op(0x71);
                            self.if_(VOID);
                            {
                                self.u32_const(ic_addr);
                                self.i64_load(24);
                                self.br(3); // -> $hit
                            }
                            self.end();
                        }
                        self.end();
                    }
                    self.else_();
                    {
                        self.local_get(self.l_t0);
                        self.u32_const(TAG_STRING);
                        self.op(0x46);
                        self.u32_const(ic_addr);
                        self.i32_load(16);
                        self.i32_const(3);
                        self.op(0x46);
                        self.op(0x71);
                        self.u32_const(ic_addr);
                        self.i32_load(12);
                        self.u32_const(self.layout.proto_epoch_addr);
                        self.i32_load(0);
                        self.op(0x46);
                        self.op(0x71);
                        self.if_(VOID);
                        {
                            self.u32_const(ic_addr);
                            self.i64_load(24);
                            self.br(2); // -> $hit
                        }
                        self.end();
                    }
                    self.end();
                    self.br(1); // -> $miss
                }
                self.end(); // end $hit (top = i64 unowned)
                self.local_set(self.l_v1);
                self.emit_dup(self.l_v1);
                self.br(1); // -> $done
            }
            self.end(); // end $miss
            self.local_get(self.l_ctx);
            self.u32_const(ic_addr);
            self.local_get(obj_local);
            self.u32_const(atom);
            self.call(FN_GET_FIELD_MISS);
            self.local_set(self.l_v1);
            self.emit_check_exc(self.l_v1, pc_after, exc_depth);
        }
        self.end(); // end $done
    }

    // Emit OP_call* / OP_call_method* with direct JIT-to-JIT fast path for argc <= 4!
    // When `direct_target = Some((expected_g_slot, expected_g_idx))`, emits a guarded direct Wasm
    // `call` inside the combined module so V8 TurboFan can inline the callee; otherwise records
    // the first observed `g_slot` into `call_ic_addr` (if non-zero) and falls back to `call_indirect`.
    #[allow(clippy::too_many_arguments)]
    fn emit_call_op(
        &mut self,
        is_method: bool,
        is_tail: bool,
        argc: usize,
        pc_after: usize,
        depth: usize,
        math_hint: u8,
        call_ic_addr: u32,
        direct_target: Option<(u32, u32)>,
    ) -> usize {
        let base = depth - argc - if is_method { 2 } else { 1 };
        let s_fn = self.slot(if is_method { base + 1 } else { base });
        let args_start = if is_method { base + 2 } else { base + 1 };

        if argc <= 4 && !is_tail {
            // Check fast JIT-to-JIT target:
            //   s_fn is TAG_OBJECT && p->class_id == BYTECODE_FUNCTION
            //   && b->arg_count == argc && b->jit_fast_fn > 0
            self.i32_const(0);
            self.local_set(self.l_t2);
            self.local_get(s_fn);
            self.i64_const(32);
            self.op(0x88);
            self.op(0xa7);
            self.u32_const(TAG_OBJECT);
            self.op(0x46);
            self.if_(VOID);
            {
                self.local_get(s_fn);
                self.op(0xa7);
                self.local_tee(self.l_t0); // JSObject *p
                self.i32_load16_u(self.layout.off_obj_class_id);
                self.u32_const(self.layout.class_id_bytecode_func);
                self.op(0x46);
                self.if_(VOID);
                {
                    self.local_get(self.l_t0);
                    self.i32_load(self.layout.off_obj_func_b);
                    self.local_tee(self.l_t1); // JSFunctionBytecode *b
                    self.i32_load16_u(self.layout.off_b_arg_count);
                    self.u32_const(argc as u32);
                    self.op(0x46);
                    self.if_(VOID);
                    {
                        self.local_get(self.l_t1);
                        self.i32_load(self.layout.off_b_jit_fast_fn);
                        self.local_set(self.l_t2);
                    }
                    self.end();
                }
                self.end();
            }
            self.end();

            self.local_get(self.l_t2);
            self.i32_const(0);
            self.op(0x4a); // i32.gt_s
            self.if_(VOID);
            {
                // Set sf->cur_pc for exact backtraces
                self.local_get(self.l_sf);
                self.u32_const(self.info.bc_buf as u32 + pc_after as u32);
                self.i32_store(self.layout.off_sf_cur_pc);
                if let Some((expected_g_slot, expected_g_idx)) = direct_target {
                    self.local_get(self.l_t2);
                    self.u32_const(expected_g_slot);
                    self.op(0x46); // i32.eq
                    self.if_(I64);
                    {
                        self.local_get(self.l_ctx);
                        self.local_get(s_fn);
                        if is_method {
                            self.local_get(self.slot(base));
                        } else {
                            self.i64_const(JS_UNDEFINED);
                        }
                        for k in 0..argc {
                            self.local_get(self.slot(args_start + k));
                        }
                        self.call(expected_g_idx);
                    }
                    self.else_();
                    {
                        self.local_get(self.l_ctx);
                        self.local_get(s_fn);
                        if is_method {
                            self.local_get(self.slot(base));
                        } else {
                            self.i64_const(JS_UNDEFINED);
                        }
                        for k in 0..argc {
                            self.local_get(self.slot(args_start + k));
                        }
                        self.local_get(self.l_t2);
                        self.call_indirect(SIG_FAST_BASE + argc as u32);
                    }
                    self.end();
                    self.local_set(self.l_v0);
                } else {
                    if call_ic_addr != 0 {
                        self.u32_const(call_ic_addr);
                        self.i32_load(0);
                        self.op(0x45); // i32.eqz
                        self.if_(VOID);
                        self.u32_const(call_ic_addr);
                        self.local_get(self.l_t2);
                        self.i32_store(0);
                        self.end();
                    }
                    // Direct `call_indirect` into e.table (exact arity fast_0..4)!
                    self.local_get(self.l_ctx);
                    self.local_get(s_fn);
                    if is_method {
                        self.local_get(self.slot(base));
                    } else {
                        self.i64_const(JS_UNDEFINED);
                    }
                    for k in 0..argc {
                        self.local_get(self.slot(args_start + k));
                    }
                    self.local_get(self.l_t2);
                    self.call_indirect(SIG_FAST_BASE + argc as u32);
                    self.local_set(self.l_v0);
                }
                // Callee consumed args[0..argc]; caller frees s_fn (and s_this if method)
                self.emit_free(s_fn);
                if is_method {
                    let s_this = self.slot(base);
                    self.emit_free(s_this);
                }
                self.emit_check_exc(self.l_v0, pc_after, base);
            }
            self.else_();
            {
                // Targeted inline Math.* fast path ONLY when OP_get_field2 named a Math.* method
                // (zero code bloat at non-Math call sites!). l_t2 is 0 here; set l_t2 = 1 if handled.
                let emit_math1 = argc == 1 && matches!(math_hint, 1..=5 | 8);
                let emit_math2 = argc == 2 && matches!(math_hint, 6 | 7 | 9);
                if emit_math1 || emit_math2 {
                    self.i32_const(0);
                    self.local_set(self.l_t2);
                    self.local_get(s_fn);
                    self.i64_const(32);
                    self.op(0x88);
                    self.op(0xa7);
                    self.u32_const(TAG_OBJECT);
                    self.op(0x46);
                    self.if_(VOID);
                    {
                        self.local_get(s_fn);
                        self.op(0xa7);
                        self.local_tee(self.l_t0);
                        self.i32_load16_u(self.layout.off_obj_class_id);
                        self.u32_const(self.layout.class_id_c_function);
                        self.op(0x46);
                        self.if_(VOID);
                        {
                            if emit_math1 {
                                self.local_get(self.l_t0);
                                self.i32_load8_u(self.layout.off_obj_cfunc_cproto);
                                self.u32_const(self.layout.cproto_f_f);
                                self.op(0x46);
                                self.if_(VOID);
                                {
                                    self.local_get(self.l_t0);
                                    self.i32_load(self.layout.off_obj_cfunc_fn);
                                    self.local_set(self.l_t1);
                                    let expected_fn = match math_hint {
                                        1 => Some((self.layout.fn_math_sqrt, 0x9fu8)),
                                        2 => Some((self.layout.fn_math_fabs, 0x99u8)),
                                        3 => Some((self.layout.fn_math_floor, 0x9cu8)),
                                        4 => Some((self.layout.fn_math_ceil, 0x9bu8)),
                                        5 => Some((self.layout.fn_math_trunc, 0x9du8)),
                                        _ => None,
                                    };
                                    let s_a0 = self.slot(args_start);
                                    if let Some((fn_ptr, wasm_op)) = expected_fn {
                                        self.local_get(self.l_t1);
                                        self.u32_const(fn_ptr);
                                        self.op(0x46);
                                        self.if_(VOID);
                                        {
                                            self.emit_try_unbox_f64(s_a0, self.f0);
                                            self.if_(VOID);
                                            {
                                                self.local_get(self.f0);
                                                self.op(wasm_op);
                                                self.local_set(self.f0);
                                                self.emit_box_f64(self.f0);
                                                self.local_set(self.l_v0);
                                                self.emit_free(s_fn);
                                                if is_method {
                                                    let s_this = self.slot(base);
                                                    self.emit_free(s_this);
                                                }
                                                self.i32_const(1);
                                                self.local_set(self.l_t2);
                                            }
                                            self.end();
                                        }
                                        self.end();
                                    } else {
                                        self.emit_try_unbox_f64(s_a0, self.f0);
                                        self.if_(VOID);
                                        {
                                            self.local_get(self.f0);
                                            self.local_get(self.l_t1);
                                            self.call_indirect(SIG_F64_F64);
                                            self.local_set(self.f0);
                                            self.emit_box_f64(self.f0);
                                            self.local_set(self.l_v0);
                                            self.emit_free(s_fn);
                                            if is_method {
                                                let s_this = self.slot(base);
                                                self.emit_free(s_this);
                                            }
                                            self.i32_const(1);
                                            self.local_set(self.l_t2);
                                        }
                                        self.end();
                                    }
                                }
                                self.end();
                            } else {
                                let s_a0 = self.slot(args_start);
                                let s_a1 = self.slot(args_start + 1);
                                if math_hint == 6 || math_hint == 7 {
                                    self.local_get(self.l_t0);
                                    self.i32_load8_u(self.layout.off_obj_cfunc_cproto);
                                    self.u32_const(self.layout.cproto_generic_magic);
                                    self.op(0x46);
                                    self.local_get(self.l_t0);
                                    self.i32_load(self.layout.off_obj_cfunc_fn);
                                    self.u32_const(self.layout.fn_math_min_max);
                                    self.op(0x46);
                                    self.op(0x71);
                                    self.local_get(self.l_t0);
                                    self.i32_load16_u(self.layout.off_obj_cfunc_magic);
                                    self.i32_const(if math_hint == 7 { 1 } else { 0 });
                                    self.op(0x46);
                                    self.op(0x71);
                                    self.if_(VOID);
                                    {
                                        self.emit_try_unbox_f64(s_a0, self.f0);
                                        self.if_(VOID);
                                        {
                                            self.emit_try_unbox_f64(s_a1, self.f1);
                                            self.if_(VOID);
                                            {
                                                self.local_get(self.f0);
                                                self.local_get(self.f1);
                                                self.op(if math_hint == 7 { 0xa5 } else { 0xa4 });
                                                self.local_set(self.f0);
                                                self.emit_box_f64(self.f0);
                                                self.local_set(self.l_v0);
                                                self.emit_free(s_fn);
                                                if is_method {
                                                    let s_this = self.slot(base);
                                                    self.emit_free(s_this);
                                                }
                                                self.i32_const(1);
                                                self.local_set(self.l_t2);
                                            }
                                            self.end();
                                        }
                                        self.end();
                                    }
                                    self.end();
                                } else {
                                    self.local_get(self.l_t0);
                                    self.i32_load8_u(self.layout.off_obj_cfunc_cproto);
                                    self.u32_const(self.layout.cproto_f_f_f);
                                    self.op(0x46);
                                    self.if_(VOID);
                                    {
                                        self.local_get(self.l_t0);
                                        self.i32_load(self.layout.off_obj_cfunc_fn);
                                        self.local_set(self.l_t1);
                                        self.emit_try_unbox_f64(s_a0, self.f0);
                                        self.if_(VOID);
                                        {
                                            self.emit_try_unbox_f64(s_a1, self.f1);
                                            self.if_(VOID);
                                            {
                                                self.local_get(self.f0);
                                                self.local_get(self.f1);
                                                self.local_get(self.l_t1);
                                                self.call_indirect(SIG_F64_F64_F64);
                                                self.local_set(self.f0);
                                                self.emit_box_f64(self.f0);
                                                self.local_set(self.l_v0);
                                                self.emit_free(s_fn);
                                                if is_method {
                                                    let s_this = self.slot(base);
                                                    self.emit_free(s_this);
                                                }
                                                self.i32_const(1);
                                                self.local_set(self.l_t2);
                                            }
                                            self.end();
                                        }
                                        self.end();
                                    }
                                    self.end();
                                }
                            }
                        }
                        self.end();
                    }
                    self.end();
                }

                if emit_math1 || emit_math2 {
                    self.local_get(self.l_t2);
                    self.op(0x45); // i32.eqz -> not handled inline
                    self.if_(VOID);
                }
                {
                    // Generic slow call via qjs_jit_call
                    for k in 0..argc {
                        self.local_get(self.l_stack_buf);
                        self.local_get(self.slot(args_start + k));
                        self.i64_store((k * 8) as u32);
                    }
                    self.local_get(self.l_ctx);
                    self.local_get(self.l_sf);
                    self.u32_const(self.info.bc_buf as u32 + pc_after as u32);
                    self.local_get(s_fn);
                    if is_method {
                        self.local_get(self.slot(base));
                    } else {
                        self.i64_const(JS_UNDEFINED);
                    }
                    self.i32_const(argc as i32);
                    self.local_get(self.l_stack_buf);
                    self.call(FN_CALL);
                    self.local_set(self.l_v0);
                    for k in 0..argc {
                        self.local_get(self.l_stack_buf);
                        self.i64_load((k * 8) as u32);
                        self.local_set(self.slot(args_start + k));
                    }
                    self.emit_check_exc(self.l_v0, pc_after, depth);
                    if is_method {
                        let s_this = self.slot(base);
                        self.emit_free(s_this);
                    }
                    self.emit_free(s_fn);
                    for k in 0..argc {
                        let sa = self.slot(args_start + k);
                        self.emit_free(sa);
                    }
                }
                if emit_math1 || emit_math2 {
                    self.end();
                }
            }
            self.end();

            self.local_get(self.l_v0);
            self.local_set(self.slot(base));
            return base + 1;
        }

        // Fallback (argc > 4 or tail call)
        for k in 0..argc {
            self.local_get(self.l_stack_buf);
            self.local_get(self.slot(args_start + k));
            self.i64_store((k * 8) as u32);
        }
        self.local_get(self.l_ctx);
        self.local_get(self.l_sf);
        self.u32_const(self.info.bc_buf as u32 + pc_after as u32);
        self.local_get(s_fn);
        if is_method {
            self.local_get(self.slot(base));
        } else {
            self.i64_const(JS_UNDEFINED);
        }
        self.i32_const(argc as i32);
        self.local_get(self.l_stack_buf);
        self.call(FN_CALL);
        self.local_set(self.l_v0);
        for k in 0..argc {
            self.local_get(self.l_stack_buf);
            self.i64_load((k * 8) as u32);
            self.local_set(self.slot(args_start + k));
        }
        self.emit_check_exc(self.l_v0, pc_after, depth);
        if is_tail {
            self.emit_done(self.l_v0, depth);
            return base + 1;
        }
        if is_method {
            let s_this = self.slot(base);
            self.emit_free(s_this);
        }
        self.emit_free(s_fn);
        for k in 0..argc {
            let sa = self.slot(args_start + k);
            self.emit_free(sa);
        }
        self.local_get(self.l_v0);
        self.local_set(self.slot(base));
        base + 1
    }
}

// ============================================================================
// Bytecode decoding, CFG & stack-depth analysis, and Wasm emission
// ============================================================================

fn read_u16(bc: &[u8], pc: usize) -> u16 {
    u16::from_le_bytes([bc[pc], bc[pc + 1]])
}
fn read_i16(bc: &[u8], pc: usize) -> i16 {
    i16::from_le_bytes([bc[pc], bc[pc + 1]])
}
fn read_u32(bc: &[u8], pc: usize) -> u32 {
    u32::from_le_bytes([bc[pc], bc[pc + 1], bc[pc + 2], bc[pc + 3]])
}
fn read_i32(bc: &[u8], pc: usize) -> i32 {
    i32::from_le_bytes([bc[pc], bc[pc + 1], bc[pc + 2], bc[pc + 3]])
}

fn branch_target(bc: &[u8], pc: usize, op: u8) -> Option<usize> {
    let info = OP_INFO[op as usize];
    match info.fmt {
        OpFmt::Label8 => {
            let off = bc[pc + 1] as i8 as isize;
            Some((pc as isize + 1 + off) as usize)
        }
        OpFmt::Label16 => {
            let off = read_i16(bc, pc + 1) as isize;
            Some((pc as isize + 1 + off) as usize)
        }
        OpFmt::Label => {
            let off = read_i32(bc, pc + 1) as isize;
            Some((pc as isize + 1 + off) as usize)
        }
        _ => None,
    }
}

fn is_uncond_jump(op: u8) -> bool {
    matches!(op, OP_goto | OP_goto8 | OP_goto16)
}

fn is_cond_jump(op: u8) -> bool {
    matches!(op, OP_if_false | OP_if_false8 | OP_if_true | OP_if_true8)
}

fn is_term_op(op: u8) -> bool {
    matches!(
        op,
        OP_return
            | OP_return_undef
            | OP_return_async
            | OP_tail_call
            | OP_tail_call_method
            | OP_throw
            | OP_throw_error
            | OP_invalid
    )
}

fn stack_effect(bc: &[u8], pc: usize, op: u8) -> (usize, usize) {
    let info = OP_INFO[op as usize];
    let mut pop = info.n_pop as usize;
    let push = info.n_push as usize;
    match info.fmt {
        OpFmt::Npop | OpFmt::NpopU16 => {
            pop += read_u16(bc, pc + 1) as usize;
        }
        OpFmt::Npopx => {
            pop += (op - OP_call0) as usize;
        }
        _ => {}
    }
    (pop, push)
}

fn refused_op(op: u8) -> bool {
    matches!(
        op,
        OP_gosub
            | OP_ret
            | OP_await
            | OP_yield
            | OP_yield_star
            | OP_async_yield_star
            | OP_return_async
            | OP_initial_yield
            | OP_for_await_of_start
            | OP_with_get_var
            | OP_with_put_var
            | OP_with_delete_var
            | OP_with_make_ref
            | OP_with_get_ref
            | OP_with_get_ref_undef
    )
}

fn op_allowed_in_fast(bc: &[u8], pc: usize, op: u8) -> bool {
    match op {
        OP_nop
        | OP_undefined
        | OP_null
        | OP_push_false
        | OP_push_true
        | OP_push_minus1..=OP_push_7
        | OP_push_i8
        | OP_push_i16
        | OP_push_i32
        | OP_push_const
        | OP_push_const8
        | OP_push_empty_string
        | OP_push_atom_value
        | OP_push_this
        | OP_fclosure
        | OP_fclosure8
        | OP_object
        | OP_drop
        | OP_nip
        | OP_nip1
        | OP_dup
        | OP_dup1
        | OP_dup2
        | OP_insert2
        | OP_insert3
        | OP_perm3
        | OP_swap
        | OP_rot3l
        | OP_rot3r
        | OP_get_loc0_loc1
        | OP_get_loc0..=OP_get_loc3
        | OP_get_loc8
        | OP_get_loc
        | OP_get_loc_check
        | OP_put_loc0..=OP_put_loc3
        | OP_put_loc8
        | OP_put_loc
        | OP_put_loc_check
        | OP_put_loc_check_init
        | OP_set_loc0..=OP_set_loc3
        | OP_set_loc8
        | OP_set_loc
        | OP_set_loc_uninitialized
        | OP_get_arg0..=OP_get_arg3
        | OP_get_arg
        | OP_put_arg0..=OP_put_arg3
        | OP_put_arg
        | OP_set_arg0..=OP_set_arg3
        | OP_set_arg
        | OP_get_var_ref0..=OP_get_var_ref3
        | OP_get_var_ref
        | OP_get_var_ref_check
        | OP_put_var_ref0..=OP_put_var_ref3
        | OP_put_var_ref
        | OP_put_var_ref_check
        | OP_set_var_ref0..=OP_set_var_ref3
        | OP_set_var_ref
        | OP_get_var_undef
        | OP_get_var
        | OP_put_var
        | OP_put_var_init
        | OP_get_field
        | OP_get_field2
        | OP_put_field
        | OP_define_field
        | OP_get_length
        | OP_get_array_el
        | OP_get_array_el2
        | OP_put_array_el
        | OP_add
        | OP_sub
        | OP_mul
        | OP_div
        | OP_mod
        | OP_pow
        | OP_shl
        | OP_sar
        | OP_shr
        | OP_and
        | OP_or
        | OP_xor
        | OP_neg
        | OP_plus
        | OP_inc
        | OP_dec
        | OP_post_inc
        | OP_post_dec
        | OP_not
        | OP_typeof
        | OP_inc_loc
        | OP_dec_loc
        | OP_add_loc
        | OP_lt
        | OP_lte
        | OP_gt
        | OP_gte
        | OP_strict_eq
        | OP_strict_neq
        | OP_eq
        | OP_neq
        | OP_in
        | OP_instanceof
        | OP_lnot
        | OP_is_undefined
        | OP_is_null
        | OP_is_undefined_or_null
        | OP_delete
        | OP_to_object
        | OP_call0..=OP_call3
        | OP_for_of_start
        | OP_for_of_next
        | OP_iterator_close
        | OP_for_in_start
        | OP_for_in_next
        | OP_goto
        | OP_goto8
        | OP_goto16
        | OP_if_false
        | OP_if_false8
        | OP_if_true
        | OP_if_true8
        | OP_return
        | OP_return_undef
        | OP_throw
        | OP_to_propkey
        | OP_check_brand
        | OP_copy_data_properties
        | OP_apply
        | OP_typeof_is_undefined
        | OP_typeof_is_function => true,
        OP_call | OP_tail_call | OP_call_method | OP_tail_call_method | OP_call_constructor
        | OP_array_from => read_u16(bc, pc + 1) <= 8,
        _ => false,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CfScope {
    Loop(usize),  // header BB
    Block(usize), // target BB (ends right before target BB)
}

struct StackifyPlan {
    /// For each BB `i`: whether `i` is a loop header, and if so its inclusive end BB.
    loop_end: Vec<Option<usize>>,
    /// For each BB `i`: whether a forward `block` ends right before BB `i`.
    has_block_end: Vec<bool>,
    /// For each BB `i`: forward `block` targets `T` opening right before BB `i`, OUTSIDE `Loop(i)`.
    open_outer: Vec<Vec<usize>>,
    /// For each BB `i`: forward `block` targets `T` opening right before BB `i`, INSIDE `Loop(i)`.
    open_inner: Vec<Vec<usize>>,
    /// For each BB `i`: loop headers `H` closing right after BB `i` (descending `H`, innermost-first).
    close_loops: Vec<Vec<usize>>,
}

/// Plans structured WebAssembly `block`/`loop` control flow for reducible CFGs in PC order.
/// Dry-runs the exact LIFO scope stack; returns `None` on any irreducible/overlapping CFG
/// so the caller seamlessly falls back to the `br_table` dispatcher.
fn plan_stackify(
    bc: &[u8],
    depth_at: &[i32],
    bb_starts: &[usize],
    pc_to_bb: &[i32],
) -> Option<StackifyPlan> {
    let n_bb = bb_starts.len();
    let len = bc.len();
    let mut loop_end: Vec<Option<usize>> = vec![None; n_bb];
    let mut block_open: Vec<Option<usize>> = vec![None; n_bb];

    // 1. Collect all explicit jump edges between BBs.
    for bb_idx in 0..n_bb {
        let mut pc = bb_starts[bb_idx];
        let bb_end = if bb_idx + 1 < n_bb {
            bb_starts[bb_idx + 1]
        } else {
            len
        };
        while pc < bb_end && depth_at[pc] >= 0 {
            let op = bc[pc];
            let sz = OP_INFO[op as usize].size as usize;
            if is_uncond_jump(op) || is_cond_jump(op) {
                let tgt_pc = branch_target(bc, pc, op)?;
                let tgt_bb = pc_to_bb[tgt_pc] as usize;
                if tgt_bb <= bb_idx {
                    // Back-edge: bb_idx -> tgt_bb
                    loop_end[tgt_bb] = Some(loop_end[tgt_bb].map_or(bb_idx, |e| e.max(bb_idx)));
                } else if tgt_bb > bb_idx + 1 {
                    // Non-fallthrough forward jump: bb_idx -> tgt_bb
                    block_open[tgt_bb] = Some(block_open[tgt_bb].map_or(bb_idx, |o| o.min(bb_idx)));
                }
                break;
            }
            if is_term_op(op) {
                break;
            }
            pc += sz;
        }
    }

    // Collect loops (H, E)
    let loops: Vec<(usize, usize)> = loop_end
        .iter()
        .enumerate()
        .filter_map(|(h, &e)| e.map(|e| (h, e)))
        .collect();

    // Check proper loop nesting: no partial overlap H1 < H2 <= E1 < E2
    for &(h1, e1) in &loops {
        for &(h2, e2) in &loops {
            if h1 < h2 && h2 <= e1 && e1 < e2 {
                return None;
            }
        }
    }

    // 2. Fixed-point resolve block_open so blocks nest cleanly around loops & each other.
    let mut changed = true;
    let mut iters = 0;
    while changed {
        changed = false;
        iters += 1;
        if iters > n_bb * 4 + 16 {
            return None;
        }
        // Pull block_open out past any loop [H, E] that it straddles (H < open <= E < T)
        for (t, slot) in block_open.iter_mut().enumerate() {
            let Some(mut o) = *slot else { continue };
            let orig = o;
            for &(h, e) in &loops {
                if h < o && o <= e && t > e {
                    o = h;
                }
            }
            if o != orig {
                *slot = Some(o);
                changed = true;
            }
        }
        // Pull block_open out to resolve any crossing blocks: o1 < o2 < t1 < t2 -> o2 = o1
        for t1 in 0..n_bb {
            let Some(o1) = block_open[t1] else { continue };
            for slot in &mut block_open[(t1 + 1)..n_bb] {
                let Some(o2) = *slot else { continue };
                if o1 < o2 && o2 < t1 {
                    *slot = Some(o1);
                    changed = true;
                }
            }
        }
    }

    // Check no forward block enters the middle of any loop (o < H < T <= E)
    for (t, slot) in block_open.iter().enumerate() {
        let Some(o) = *slot else { continue };
        for &(h, e) in &loops {
            if o < h && h < t && t <= e {
                return None;
            }
        }
    }

    // 3. Build per-BB open/close lists and dry-run LIFO scope stack!
    let mut has_block_end = vec![false; n_bb];
    let mut open_outer: Vec<Vec<usize>> = vec![Vec::new(); n_bb];
    let mut open_inner: Vec<Vec<usize>> = vec![Vec::new(); n_bb];
    let mut close_loops: Vec<Vec<usize>> = vec![Vec::new(); n_bb];

    for t in 0..n_bb {
        if let Some(o) = block_open[t] {
            has_block_end[t] = true;
            if let Some(e) = loop_end[o] {
                if t <= e {
                    open_inner[o].push(t);
                } else {
                    open_outer[o].push(t);
                }
            } else {
                open_outer[o].push(t);
            }
        }
    }
    for i in 0..n_bb {
        open_outer[i].sort_unstable_by(|a, b| b.cmp(a)); // descending T (outermost first)
        open_inner[i].sort_unstable_by(|a, b| b.cmp(a));
    }
    for &(h, e) in &loops {
        close_loops[e].push(h);
    }
    for cl in &mut close_loops {
        cl.sort_unstable_by(|a, b| b.cmp(a)); // descending H (innermost first)
    }

    // Dry-run LIFO verification!
    let mut stack: Vec<CfScope> = Vec::new();
    for i in 0..n_bb {
        if has_block_end[i] && stack.pop() != Some(CfScope::Block(i)) {
            return None;
        }
        for &t in &open_outer[i] {
            stack.push(CfScope::Block(t));
        }
        if loop_end[i].is_some() {
            stack.push(CfScope::Loop(i));
        }
        for &t in &open_inner[i] {
            stack.push(CfScope::Block(t));
        }
        for &h in &close_loops[i] {
            if stack.pop() != Some(CfScope::Loop(h)) {
                return None;
            }
        }
    }
    if !stack.is_empty() {
        return None;
    }

    Some(StackifyPlan {
        loop_end,
        has_block_end,
        open_outer,
        open_inner,
        close_loops,
    })
}

struct ObjTemplates {
    /// `OP_object` PC -> shared QuickJS `JSShape*` pointer owned by `b->jit_shapes`.
    obj_shape: HashMap<usize, u32>,
    /// `OP_define_field` PC -> direct property slot index in the template shape.
    define_slot: HashMap<usize, u32>,
}

fn op_lowest_touched(bc: &[u8], pc: usize, op: u8, depth: usize) -> usize {
    let (pop, _) = stack_effect(bc, pc, op);
    let mut low = depth.saturating_sub(pop);
    match op {
        OP_define_field | OP_define_method | OP_set_proto | OP_put_field | OP_check_brand
        | OP_get_field2 => {
            low = low.min(depth.saturating_sub(2));
        }
        OP_define_array_el | OP_define_method_computed | OP_append => {
            low = low.min(depth.saturating_sub(3));
        }
        OP_copy_data_properties => {
            let mask = bc[pc + 1] as usize;
            let max_off = (mask & 3).max((mask >> 2) & 7).max((mask >> 5) & 7);
            low = low.min(depth.saturating_sub(max_off + 1));
        }
        OP_for_in_next => {
            low = low.min(depth.saturating_sub(1));
        }
        OP_for_of_next => {
            let off = bc[pc + 1] as usize;
            low = low.min(depth.saturating_sub(3 + off));
        }
        _ => {}
    }
    low
}

/// Identifies object literals (`OP_object` followed by one or more `OP_define_field`s on that
/// unaliased stack slot) and builds shared QuickJS `JSShape` templates once at compile time.
fn plan_object_templates(
    ctx: *mut std::ffi::c_void,
    b: *mut std::ffi::c_void,
    bc: &[u8],
    depth_at: &[i32],
) -> ObjTemplates {
    let mut obj_shape = HashMap::new();
    let mut define_slot = HashMap::new();
    let len = bc.len();

    let mut jumps: Vec<(usize, usize)> = Vec::new();
    let mut jpc = 0usize;
    while jpc < len {
        let op = bc[jpc];
        let sz = OP_INFO[op as usize].size as usize;
        if sz == 0 {
            break;
        }
        if depth_at[jpc] >= 0 {
            if let Some(dst) = branch_target(bc, jpc, op) {
                jumps.push((jpc, dst));
            }
        }
        jpc += sz;
    }

    let mut pc_obj = 0usize;
    while pc_obj < len {
        let op0 = bc[pc_obj];
        let sz0 = OP_INFO[op0 as usize].size as usize;
        if sz0 == 0 {
            break;
        }
        if op0 == OP_object && depth_at[pc_obj] >= 0 {
            let d_obj = depth_at[pc_obj] as usize;
            let mut fields: Vec<(usize, u32)> = Vec::new();
            let mut p = pc_obj + sz0;
            while p < len {
                if depth_at[p] < 0 {
                    break;
                }
                let d = depth_at[p] as usize;
                if d <= d_obj {
                    break;
                }
                let op = bc[p];
                let sz = OP_INFO[op as usize].size as usize;
                if sz == 0 {
                    break;
                }
                if op == OP_define_field && d == d_obj + 2 {
                    let atom = read_u32(bc, p + 1);
                    if fields.len() >= 32 || fields.iter().any(|&(_, a)| a == atom) {
                        break;
                    }
                    fields.push((p, atom));
                    p += sz;
                    continue;
                }
                if op_lowest_touched(bc, p, op, d) <= d_obj || is_term_op(op) {
                    break;
                }
                p += sz;
            }
            if !fields.is_empty() {
                let pc_end = fields.last().unwrap().0;
                let mut cf_ok = true;
                for &(src, dst) in &jumps {
                    let src_in = src >= pc_obj && src <= pc_end;
                    let dst_strict_in = dst > pc_obj && dst <= pc_end;
                    if !src_in && dst_strict_in {
                        cf_ok = false;
                        break;
                    }
                    if src_in && (dst < pc_obj || dst > pc_end) {
                        cf_ok = false;
                        break;
                    }
                    if src_in {
                        if dst > src {
                            if fields.iter().any(|&(df, _)| src < df && df < dst) {
                                cf_ok = false;
                                break;
                            }
                        } else if fields.iter().any(|&(df, _)| dst <= df && df <= src) {
                            cf_ok = false;
                            break;
                        }
                    }
                }
                if cf_ok {
                    let atoms: Vec<u32> = fields.iter().map(|&(_, a)| a).collect();
                    let sh = unsafe {
                        qjs_jit_make_template_shape(ctx, b, atoms.as_ptr(), atoms.len() as u32)
                    };
                    if sh != 0 {
                        obj_shape.insert(pc_obj, sh);
                        for (slot, &(df_pc, _)) in fields.iter().enumerate() {
                            define_slot.insert(df_pc, slot as u32);
                        }
                    }
                }
            }
        }
        pc_obj += sz0;
    }

    ObjTemplates {
        obj_shape,
        define_slot,
    }
}

struct CallSiteSpec {
    pc: usize,
    ic_addr: u32,
    direct: Option<(u32, u32)>,
}

#[allow(clippy::too_many_arguments)]
fn emit_fn_body(
    ctx: *mut std::ffi::c_void,
    b: *mut std::ffi::c_void,
    layout: JitLayout,
    info: JitFnInfo,
    bc: &[u8],
    depth_at: &[i32],
    is_target: &[bool],
    bb_starts: &[usize],
    pc_to_bb: &[i32],
    ic_pcs: &[usize],
    ic_base: u32,
    for_of_depths: &[usize],
    obj_templates: &ObjTemplates,
    call_sites: &[CallSiteSpec],
    is_fast: bool,
) -> Vec<u8> {
    let len = bc.len();
    let ic_addr_for = |pc: usize| -> u32 {
        let idx = ic_pcs.binary_search(&pc).unwrap();
        ic_base + (idx as u32) * 32
    };

    let mut w = WasmBuf::new(layout, info, is_fast, for_of_depths.to_vec());

    // Function prologue
    if is_fast {
        // 1. Check unified stack byte budget and JitFastFrame cap:
        //    if jit_fast_top >= fast_frame_cap || jit_stack_rem < frame_bytes
        //    -> free args, throw stack overflow, return JS_EXCEPTION
        w.u32_const(layout.fast_top_addr);
        w.i32_load(0);
        w.local_tee(w.l_t0);
        w.u32_const(layout.fast_frame_cap);
        w.op(0x4f); // i32.ge_u
        w.u32_const(layout.stack_rem_addr);
        w.i32_load(0);
        w.local_tee(w.l_t2);
        w.u32_const(w.frame_bytes);
        w.op(0x49); // i32.lt_u
        w.op(0x72); // i32.or
        w.if_(VOID);
        for i in 0..info.arg_count {
            let a = w.arg_local(i);
            w.emit_free(a);
        }
        w.local_get(w.l_ctx);
        w.call(FN_THROW_STACK_OVERFLOW);
        w.i64_const(JS_EXCEPTION);
        w.ret();
        w.end();

        // 2. Check interrupt counter: if --ctx->interrupt_counter <= 0 -> poll
        w.local_get(w.l_ctx);
        w.local_get(w.l_ctx);
        w.i32_load(layout.off_ctx_interrupt_counter);
        w.i32_const(1);
        w.op(0x6b);
        w.local_tee(w.l_t1);
        w.i32_store(layout.off_ctx_interrupt_counter);
        w.local_get(w.l_t1);
        w.i32_const(0);
        w.op(0x4c);
        w.if_(VOID);
        w.local_get(w.l_ctx);
        w.call(FN_POLL_INTERRUPTS);
        w.if_(VOID);
        for i in 0..info.arg_count {
            let a = w.arg_local(i);
            w.emit_free(a);
        }
        w.i64_const(JS_EXCEPTION);
        w.ret();
        w.end();
        w.u32_const(layout.stack_rem_addr);
        w.i32_load(0);
        w.local_set(w.l_t2);
        w.end();

        // 3. Push JitFastFrame at jit_fast_frames[l_t0], charge stack budget
        w.u32_const(layout.fast_top_addr);
        w.local_get(w.l_t0);
        w.i32_const(1);
        w.op(0x6a);
        w.i32_store(0);

        w.u32_const(layout.stack_rem_addr);
        w.local_get(w.l_t2);
        w.u32_const(w.frame_bytes);
        w.op(0x6b); // i32.sub
        w.i32_store(0);

        // l_sf = fast_frames_addr + l_t0 * fast_frame_size
        w.u32_const(layout.fast_frames_addr);
        w.local_get(w.l_t0);
        w.u32_const(layout.fast_frame_size);
        w.op(0x6c); // i32.mul
        w.op(0x6a);
        w.local_tee(w.l_sf);
        w.u32_const(layout.off_fast_scratch);
        w.op(0x6a);
        w.local_set(w.l_stack_buf);

        // l_t1 = ctx->rt
        w.local_get(w.l_ctx);
        w.i32_load(layout.off_ctx_rt);
        w.local_set(w.l_t1);

        // sf->prev_frame = rt->current_stack_frame
        w.local_get(w.l_sf);
        w.local_get(w.l_t1);
        w.i32_load(layout.off_rt_cur_sf);
        w.i32_store(layout.off_sf_prev);

        // sf->cur_func = func_obj
        w.local_get(w.l_sf);
        w.local_get(w.l_func);
        w.i64_store(layout.off_sf_cur_func);

        // sf->is_strict_mode = info.is_strict_mode
        w.local_get(w.l_sf);
        w.i32_const(info.is_strict_mode as i32);
        w.i32_store8(layout.off_sf_is_strict);

        // sf->cur_pc = bc_buf
        w.local_get(w.l_sf);
        w.u32_const(info.bc_buf as u32);
        w.i32_store(layout.off_sf_cur_pc);

        // rt->current_stack_frame = sf
        w.local_get(w.l_t1);
        w.local_get(w.l_sf);
        w.i32_store(layout.off_rt_cur_sf);

        // Initialize JS local variables in Wasm registers to JS_UNDEFINED
        for i in 0..info.var_count {
            w.i64_const(JS_UNDEFINED);
            w.local_set(w.var_local(i));
        }
    } else {
        w.local_get(w.l_js);
        w.i32_load(layout.off_js_var_buf);
        w.local_set(w.l_var_buf);

        w.local_get(w.l_js);
        w.i32_load(layout.off_js_arg_buf);
        w.local_set(w.l_arg_buf);

        w.local_get(w.l_js);
        w.i32_load(layout.off_js_stack_buf);
        w.local_set(w.l_stack_buf);

        w.local_get(w.l_js);
        w.i32_load(layout.off_js_sf);
        w.local_set(w.l_sf);
    }

    let n_bb = bb_starts.len();
    let stackify = plan_stackify(bc, depth_at, bb_starts, pc_to_bb);
    if stackify.is_some() {
        unsafe {
            let p = layout.fast_calls_addr as *mut u32;
            *p = (*p).wrapping_add(1);
        }
    }

    w.block(VOID); // $epilogue (block_depth = 1)
    w.block(VOID); // $exc      (block_depth = 2)
    if stackify.is_none() {
        w.i32_const(0);
        w.local_set(w.l_bb);
        w.loop_(VOID); // $dispatch (block_depth = 3)
        for _ in 0..n_bb {
            w.block(VOID);
        }
        w.local_get(w.l_bb);
        w.op(0x0e); // br_table
        push_u32(&mut w.code, (n_bb - 1) as u32);
        for idx in 0..n_bb {
            push_u32(&mut w.code, idx as u32);
        }
    }

    let mut cf_stack: Vec<(CfScope, u32)> = Vec::new();
    let lookup_cf_bd = |cf_stack: &[(CfScope, u32)], bb_idx: usize, tgt_bb: usize| -> u32 {
        let want = if tgt_bb <= bb_idx {
            CfScope::Loop(tgt_bb)
        } else {
            CfScope::Block(tgt_bb)
        };
        for &(sc, bd) in cf_stack.iter().rev() {
            if sc == want {
                return bd;
            }
        }
        unreachable!("stackify target scope missing")
    };

    for bb_idx in 0..n_bb {
        let dispatch_depth = if let Some(ref plan) = stackify {
            if plan.has_block_end[bb_idx] {
                w.end();
                let popped = cf_stack.pop();
                debug_assert_eq!(popped.map(|x| x.0), Some(CfScope::Block(bb_idx)));
            }
            for &t in &plan.open_outer[bb_idx] {
                w.block(VOID);
                cf_stack.push((CfScope::Block(t), w.block_depth));
            }
            if plan.loop_end[bb_idx].is_some() {
                w.loop_(VOID);
                cf_stack.push((CfScope::Loop(bb_idx), w.block_depth));
            }
            for &t in &plan.open_inner[bb_idx] {
                w.block(VOID);
                cf_stack.push((CfScope::Block(t), w.block_depth));
            }
            0
        } else {
            w.end();
            (n_bb - 1 - bb_idx) as u32
        };

        let mut pc = bb_starts[bb_idx];
        let bb_end = if bb_idx + 1 < n_bb {
            bb_starts[bb_idx + 1]
        } else {
            len
        };
        let mut depth = depth_at[pc] as usize;
        let mut terminated = false;
        let mut math_hints = vec![0u8; info.stack_size as usize + 1];

        while pc < bb_end && depth_at[pc] >= 0 {
            let op = bc[pc];
            let sz = OP_INFO[op as usize].size as usize;
            let pc_after = pc + sz;
            let clear_from = op_lowest_touched(bc, pc, op, depth);

            // Peephole: `OP_add` immediately followed by `OP_call_method 1` (fused `startsWith(a + b)`)
            if op == OP_add
                && pc_after + 3 <= bb_end
                && bc[pc_after] == OP_call_method
                && !is_target[pc_after]
                && read_u16(bc, pc_after + 1) == 1
                && depth >= 4
            {
                let next_after = pc_after + 3;
                let s_this = w.slot(depth - 4);
                let s_fn = w.slot(depth - 3);
                let s_a = w.slot(depth - 2);
                let s_b = w.slot(depth - 1);

                // Inline fast path for 8-bit normal-string `s.startsWith(a + b)` (zero C calls!)
                w.i32_const(0);
                w.local_set(w.l_t3); // handled = 0
                                     // Check tags: this, a, b == TAG_STRING and fn == TAG_OBJECT
                w.local_get(s_this);
                w.i64_const(32);
                w.op(0x88);
                w.op(0xa7);
                w.u32_const(TAG_STRING);
                w.op(0x46);
                w.local_get(s_a);
                w.i64_const(32);
                w.op(0x88);
                w.op(0xa7);
                w.u32_const(TAG_STRING);
                w.op(0x46);
                w.op(0x71); // i32.and
                w.local_get(s_b);
                w.i64_const(32);
                w.op(0x88);
                w.op(0xa7);
                w.u32_const(TAG_STRING);
                w.op(0x46);
                w.op(0x71);
                w.local_get(s_fn);
                w.i64_const(32);
                w.op(0x88);
                w.op(0xa7);
                w.u32_const(TAG_OBJECT);
                w.op(0x46);
                w.op(0x71);
                w.if_(VOID);
                {
                    // Check fn is String.prototype.startsWith (js_string_includes, magic=1)
                    w.local_get(s_fn);
                    w.op(0xa7);
                    w.local_tee(w.l_t0);
                    w.i32_load16_u(layout.off_obj_class_id);
                    w.u32_const(layout.class_id_c_function);
                    w.op(0x46);
                    w.local_get(w.l_t0);
                    w.i32_load8_u(layout.off_obj_cfunc_cproto);
                    w.u32_const(layout.cproto_generic_magic);
                    w.op(0x46);
                    w.op(0x71);
                    w.local_get(w.l_t0);
                    w.i32_load16_u(layout.off_obj_cfunc_magic);
                    w.i32_const(1);
                    w.op(0x46);
                    w.op(0x71);
                    w.local_get(w.l_t0);
                    w.i32_load(layout.off_obj_cfunc_fn);
                    w.u32_const(layout.js_string_includes_fn);
                    w.op(0x46);
                    w.op(0x71);
                    w.if_(VOID);
                    {
                        // Check all 3 strings are 8-bit (sign bit of len word == 0) and kind == NORMAL
                        w.local_get(s_this);
                        w.op(0xa7);
                        w.i32_load(layout.off_str_len);
                        w.local_tee(w.l_t2); // len_s
                        w.local_get(s_a);
                        w.op(0xa7);
                        w.i32_load(layout.off_str_len);
                        w.local_tee(w.l_t0); // len_a
                        w.op(0x72); // i32.or
                        w.local_get(s_b);
                        w.op(0xa7);
                        w.i32_load(layout.off_str_len);
                        w.local_tee(w.l_t1); // len_b
                        w.op(0x72); // i32.or
                        w.i32_const(0);
                        w.op(0x4e); // i32.ge_s (all three have is_wide_char == 0)

                        w.local_get(s_this);
                        w.op(0xa7);
                        w.i32_load8_u(layout.off_str_kind_byte);
                        w.local_get(s_a);
                        w.op(0xa7);
                        w.i32_load8_u(layout.off_str_kind_byte);
                        w.op(0x72);
                        w.local_get(s_b);
                        w.op(0xa7);
                        w.i32_load8_u(layout.off_str_kind_byte);
                        w.op(0x72);
                        w.u32_const(layout.str_kind_mask);
                        w.op(0x71);
                        w.op(0x45); // i32.eqz (all three kind == NORMAL)
                        w.op(0x71); // i32.and
                        w.if_(VOID);
                        {
                            w.i32_const(1);
                            w.local_set(w.l_t3); // handled = 1
                            w.i64_const(JS_FALSE);
                            w.local_set(w.l_v0);
                            // Check len_a + len_b <= len_s (unsigned; both < 2^31 so no overflow)
                            w.local_get(w.l_t0);
                            w.local_get(w.l_t1);
                            w.op(0x6a); // len_a + len_b
                            w.local_get(w.l_t2); // len_s
                            w.op(0x4d); // i32.le_u
                            w.if_(VOID);
                            {
                                w.i64_const(JS_TRUE);
                                w.local_set(w.l_v0);
                                // Compare a[0..len_a] against s[0..len_a]
                                w.i32_const(0);
                                w.local_set(w.l_t2); // i = 0
                                w.block(VOID);
                                w.loop_(VOID);
                                {
                                    w.local_get(w.l_t2);
                                    w.local_get(w.l_t0); // len_a
                                    w.op(0x4f); // i32.ge_u
                                    w.br_if(1); // break block
                                    w.local_get(s_this);
                                    w.op(0xa7);
                                    w.local_get(w.l_t2);
                                    w.op(0x6a);
                                    w.i32_load8_u(layout.off_str_u8);
                                    w.local_get(s_a);
                                    w.op(0xa7);
                                    w.local_get(w.l_t2);
                                    w.op(0x6a);
                                    w.i32_load8_u(layout.off_str_u8);
                                    w.op(0x47); // i32.ne
                                    w.if_(VOID);
                                    w.i64_const(JS_FALSE);
                                    w.local_set(w.l_v0);
                                    w.br(2); // break block
                                    w.end();
                                    w.local_get(w.l_t2);
                                    w.i32_const(1);
                                    w.op(0x6a);
                                    w.local_set(w.l_t2);
                                    w.br(0); // continue loop
                                }
                                w.end();
                                w.end();
                                // If prefix `a` matched, compare b[0..len_b] against s[len_a..len_a+len_b]
                                w.local_get(w.l_v0);
                                w.i64_const(JS_TRUE);
                                w.op(0x51); // i64.eq
                                w.if_(VOID);
                                {
                                    w.local_get(s_this);
                                    w.op(0xa7);
                                    w.local_get(w.l_t0); // len_a
                                    w.op(0x6a);
                                    w.local_set(w.l_t0); // s_off = p_s + len_a
                                    w.i32_const(0);
                                    w.local_set(w.l_t2); // j = 0
                                    w.block(VOID);
                                    w.loop_(VOID);
                                    {
                                        w.local_get(w.l_t2);
                                        w.local_get(w.l_t1); // len_b
                                        w.op(0x4f); // i32.ge_u
                                        w.br_if(1);
                                        w.local_get(w.l_t0);
                                        w.local_get(w.l_t2);
                                        w.op(0x6a);
                                        w.i32_load8_u(layout.off_str_u8);
                                        w.local_get(s_b);
                                        w.op(0xa7);
                                        w.local_get(w.l_t2);
                                        w.op(0x6a);
                                        w.i32_load8_u(layout.off_str_u8);
                                        w.op(0x47); // i32.ne
                                        w.if_(VOID);
                                        w.i64_const(JS_FALSE);
                                        w.local_set(w.l_v0);
                                        w.br(2);
                                        w.end();
                                        w.local_get(w.l_t2);
                                        w.i32_const(1);
                                        w.op(0x6a);
                                        w.local_set(w.l_t2);
                                        w.br(0);
                                    }
                                    w.end();
                                    w.end();
                                }
                                w.end();
                            }
                            w.end();
                            // Free s_this, s_fn, s_a, s_b inline
                            w.emit_free(s_this);
                            w.emit_free(s_fn);
                            w.emit_free(s_a);
                            w.emit_free(s_b);
                        }
                        w.end();
                    }
                    w.end();
                }
                w.end();

                w.local_get(w.l_t3);
                w.op(0x45); // i32.eqz (not handled -> slow C path)
                w.if_(VOID);
                {
                    w.local_get(w.l_ctx);
                    w.local_get(w.l_sf);
                    w.u32_const(info.bc_buf as u32 + next_after as u32);
                    w.local_get(s_this);
                    w.local_get(s_fn);
                    w.local_get(s_a);
                    w.local_get(s_b);
                    w.call(FN_CALL_METHOD1_ADD);
                    w.local_set(w.l_v0);
                    w.emit_check_exc(w.l_v0, next_after, depth - 4);
                }
                w.end();
                w.local_get(w.l_v0);
                w.local_set(w.slot(depth - 4));
                for h in &mut math_hints[(depth - 4)..] {
                    *h = 0;
                }
                depth -= 3;
                pc = next_after;
                continue;
            }

            match op {
                OP_nop => {}
                OP_undefined => {
                    w.i64_const(JS_UNDEFINED);
                    w.local_set(w.slot(depth));
                    depth += 1;
                }
                OP_null => {
                    w.i64_const(JS_NULL);
                    w.local_set(w.slot(depth));
                    depth += 1;
                }
                OP_push_false => {
                    w.i64_const(JS_FALSE);
                    w.local_set(w.slot(depth));
                    depth += 1;
                }
                OP_push_true => {
                    w.i64_const(JS_TRUE);
                    w.local_set(w.slot(depth));
                    depth += 1;
                }
                OP_push_minus1..=OP_push_7 => {
                    let val = (op as i32 - OP_push_0 as i32) as u32 as u64;
                    w.i64_const(val);
                    w.local_set(w.slot(depth));
                    depth += 1;
                }
                OP_push_i8 => {
                    let val = (bc[pc + 1] as i8 as i32) as u32 as u64;
                    w.i64_const(val);
                    w.local_set(w.slot(depth));
                    depth += 1;
                }
                OP_push_i16 => {
                    let val = (read_i16(bc, pc + 1) as i32) as u32 as u64;
                    w.i64_const(val);
                    w.local_set(w.slot(depth));
                    depth += 1;
                }
                OP_push_i32 => {
                    let val = read_u32(bc, pc + 1) as u64;
                    w.i64_const(val);
                    w.local_set(w.slot(depth));
                    depth += 1;
                }
                OP_push_const | OP_push_const8 => {
                    let idx = if op == OP_push_const8 {
                        bc[pc + 1] as u32
                    } else {
                        read_u32(bc, pc + 1)
                    };
                    let cval = unsafe { *info.cpool.add(idx as usize) };
                    if cval < REFCOUNT_MIN {
                        w.i64_const(cval);
                        w.local_set(w.slot(depth));
                    } else {
                        w.u32_const(info.cpool as u32 + idx * 8);
                        w.i64_load(0);
                        w.local_set(w.l_v0);
                        w.emit_dup(w.l_v0);
                        w.local_get(w.l_v0);
                        w.local_set(w.slot(depth));
                    }
                    depth += 1;
                }
                OP_push_empty_string => {
                    w.local_get(w.l_ctx);
                    w.call(FN_EMPTY_STRING);
                    w.local_set(w.slot(depth));
                    depth += 1;
                }
                OP_push_atom_value => {
                    let atom = read_u32(bc, pc + 1);
                    let str_ptr = unsafe { qjs_jit_atom_str(ctx, atom) };
                    if str_ptr != 0 {
                        // Inline ref_count++ on the pinned string atom (zero C call!)
                        w.u32_const(str_ptr.wrapping_sub(4));
                        w.u32_const(str_ptr.wrapping_sub(4));
                        w.i32_load(0);
                        w.i32_const(1);
                        w.op(0x6a);
                        w.i32_store(0);
                        w.i64_const(((TAG_STRING as u64) << 32) | (str_ptr as u64));
                        w.local_set(w.slot(depth));
                    } else {
                        w.local_get(w.l_ctx);
                        w.u32_const(atom);
                        w.call(FN_ATOM_TO_VALUE);
                        w.local_set(w.slot(depth));
                    }
                    depth += 1;
                }
                OP_push_this => {
                    w.local_get(w.l_ctx);
                    w.u32_const(b as u32);
                    w.emit_load_this();
                    w.call(FN_PUSH_THIS);
                    w.local_set(w.l_v0);
                    w.emit_check_exc(w.l_v0, pc_after, depth);
                    w.local_get(w.l_v0);
                    w.local_set(w.slot(depth));
                    depth += 1;
                }
                OP_fclosure | OP_fclosure8 => {
                    let idx = if op == OP_fclosure8 {
                        bc[pc + 1] as u32
                    } else {
                        read_u32(bc, pc + 1)
                    };
                    w.local_get(w.l_ctx);
                    w.u32_const(b as u32);
                    w.u32_const(idx);
                    w.emit_load_var_refs();
                    w.local_get(w.l_sf);
                    w.call(FN_FCLOSURE);
                    w.local_set(w.l_v0);
                    w.emit_check_exc(w.l_v0, pc_after, depth);
                    w.local_get(w.l_v0);
                    w.local_set(w.slot(depth));
                    depth += 1;
                }
                OP_object => {
                    w.local_get(w.l_ctx);
                    if let Some(&sh) = obj_templates.obj_shape.get(&pc) {
                        w.u32_const(sh);
                        w.call(FN_NEW_OBJECT_SHAPE);
                    } else {
                        w.call(FN_NEW_OBJECT);
                    }
                    w.local_set(w.l_v0);
                    w.emit_check_exc(w.l_v0, pc_after, depth);
                    w.local_get(w.l_v0);
                    w.local_set(w.slot(depth));
                    depth += 1;
                }
                OP_array_from => {
                    let argc = read_u16(bc, pc + 1) as usize;
                    let base = depth - argc;
                    for k in 0..argc {
                        w.local_get(w.l_stack_buf);
                        w.local_get(w.slot(base + k));
                        w.i64_store((k * 8) as u32);
                    }
                    w.local_get(w.l_ctx);
                    w.i32_const(argc as i32);
                    w.local_get(w.l_stack_buf);
                    w.call(FN_ARRAY_FROM);
                    w.local_set(w.l_v0);
                    w.emit_check_exc(w.l_v0, pc_after, base);
                    w.local_get(w.l_v0);
                    w.local_set(w.slot(base));
                    depth = base + 1;
                }

                // Stack manipulation
                OP_drop => {
                    depth -= 1;
                    let s = w.slot(depth);
                    w.emit_free(s);
                }
                OP_nip => {
                    let s_a = w.slot(depth - 2);
                    let s_b = w.slot(depth - 1);
                    w.emit_free(s_a);
                    w.local_get(s_b);
                    w.local_set(s_a);
                    depth -= 1;
                }
                OP_nip1 => {
                    let s_a = w.slot(depth - 3);
                    let s_b = w.slot(depth - 2);
                    let s_c = w.slot(depth - 1);
                    w.emit_free(s_a);
                    w.local_get(s_b);
                    w.local_set(s_a);
                    w.local_get(s_c);
                    w.local_set(s_b);
                    depth -= 1;
                }
                OP_dup => {
                    let s = w.slot(depth - 1);
                    w.emit_dup(s);
                    w.local_get(s);
                    w.local_set(w.slot(depth));
                    depth += 1;
                }
                OP_dup1 => {
                    let s_a = w.slot(depth - 2);
                    let s_b = w.slot(depth - 1);
                    let s_2 = w.slot(depth);
                    w.local_get(s_b);
                    w.local_set(s_2);
                    w.emit_dup(s_a);
                    w.local_get(s_a);
                    w.local_set(s_b);
                    depth += 1;
                }
                OP_dup2 => {
                    let s_a = w.slot(depth - 2);
                    let s_b = w.slot(depth - 1);
                    w.emit_dup(s_a);
                    w.emit_dup(s_b);
                    w.local_get(s_a);
                    w.local_set(w.slot(depth));
                    w.local_get(s_b);
                    w.local_set(w.slot(depth + 1));
                    depth += 2;
                }
                OP_insert2 => {
                    let s0 = w.slot(depth - 2);
                    let s1 = w.slot(depth - 1);
                    let s2 = w.slot(depth);
                    w.emit_dup(s1);
                    w.local_get(s1);
                    w.local_set(s2);
                    w.local_get(s0);
                    w.local_set(s1);
                    w.local_get(s2);
                    w.local_set(s0);
                    depth += 1;
                }
                OP_insert3 => {
                    let s0 = w.slot(depth - 3);
                    let s1 = w.slot(depth - 2);
                    let s2 = w.slot(depth - 1);
                    let s3 = w.slot(depth);
                    w.emit_dup(s2);
                    w.local_get(s2);
                    w.local_set(s3);
                    w.local_get(s1);
                    w.local_set(s2);
                    w.local_get(s0);
                    w.local_set(s1);
                    w.local_get(s3);
                    w.local_set(s0);
                    depth += 1;
                }
                OP_perm3 => {
                    let s0 = w.slot(depth - 3);
                    let s1 = w.slot(depth - 2);
                    w.local_get(s0);
                    w.local_set(w.l_v0);
                    w.local_get(s1);
                    w.local_set(s0);
                    w.local_get(w.l_v0);
                    w.local_set(s1);
                }
                OP_swap => {
                    let s0 = w.slot(depth - 2);
                    let s1 = w.slot(depth - 1);
                    w.local_get(s0);
                    w.local_set(w.l_v0);
                    w.local_get(s1);
                    w.local_set(s0);
                    w.local_get(w.l_v0);
                    w.local_set(s1);
                }
                OP_rot3l => {
                    let s0 = w.slot(depth - 3);
                    let s1 = w.slot(depth - 2);
                    let s2 = w.slot(depth - 1);
                    w.local_get(s0);
                    w.local_set(w.l_v0);
                    w.local_get(s1);
                    w.local_set(s0);
                    w.local_get(s2);
                    w.local_set(s1);
                    w.local_get(w.l_v0);
                    w.local_set(s2);
                }
                OP_rot3r => {
                    let s0 = w.slot(depth - 3);
                    let s1 = w.slot(depth - 2);
                    let s2 = w.slot(depth - 1);
                    w.local_get(s2);
                    w.local_set(w.l_v0);
                    w.local_get(s1);
                    w.local_set(s2);
                    w.local_get(s0);
                    w.local_set(s1);
                    w.local_get(w.l_v0);
                    w.local_set(s0);
                }

                // Locals and args (register-resident in `g`, linear memory in `f`)
                OP_get_loc0_loc1 => {
                    w.emit_load_var(0);
                    w.local_set(w.l_v0);
                    w.emit_dup(w.l_v0);
                    w.local_get(w.l_v0);
                    w.local_set(w.slot(depth));
                    w.emit_load_var(1);
                    w.local_set(w.l_v0);
                    w.emit_dup(w.l_v0);
                    w.local_get(w.l_v0);
                    w.local_set(w.slot(depth + 1));
                    depth += 2;
                }
                OP_get_loc0..=OP_get_loc3 | OP_get_loc8 | OP_get_loc | OP_get_loc_check => {
                    let idx = match op {
                        OP_get_loc0..=OP_get_loc3 => (op - OP_get_loc0) as u32,
                        OP_get_loc8 => bc[pc + 1] as u32,
                        _ => read_u16(bc, pc + 1) as u32,
                    };
                    w.emit_load_var(idx);
                    w.local_set(w.l_v0);
                    if op == OP_get_loc_check {
                        w.local_get(w.l_v0);
                        w.i64_const(JS_UNINITIALIZED);
                        w.op(0x51);
                        w.if_(VOID);
                        w.local_get(w.l_ctx);
                        w.u32_const(b as u32);
                        w.u32_const(idx);
                        w.i32_const(0);
                        w.call(FN_THROW_REF_ERR);
                        w.emit_exception(pc_after, depth);
                        w.end();
                    }
                    w.emit_dup(w.l_v0);
                    w.local_get(w.l_v0);
                    w.local_set(w.slot(depth));
                    depth += 1;
                }
                OP_put_loc0..=OP_put_loc3
                | OP_put_loc8
                | OP_put_loc
                | OP_put_loc_check
                | OP_put_loc_check_init => {
                    let idx = match op {
                        OP_put_loc0..=OP_put_loc3 => (op - OP_put_loc0) as u32,
                        OP_put_loc8 => bc[pc + 1] as u32,
                        _ => read_u16(bc, pc + 1) as u32,
                    };
                    w.emit_load_var(idx);
                    w.local_set(w.l_v0);
                    if op == OP_put_loc_check {
                        w.local_get(w.l_v0);
                        w.i64_const(JS_UNINITIALIZED);
                        w.op(0x51);
                        w.if_(VOID);
                        w.local_get(w.l_ctx);
                        w.u32_const(b as u32);
                        w.u32_const(idx);
                        w.i32_const(0);
                        w.call(FN_THROW_REF_ERR);
                        w.emit_exception(pc_after, depth);
                        w.end();
                    }
                    if op == OP_put_loc_check_init {
                        w.local_get(w.l_v0);
                        w.i64_const(JS_UNINITIALIZED);
                        w.op(0x52);
                        w.if_(VOID);
                        w.local_get(w.l_ctx);
                        w.u32_const(b as u32);
                        w.u32_const(idx);
                        w.i32_const(1);
                        w.call(FN_THROW_REF_ERR);
                        w.emit_exception(pc_after, depth);
                        w.end();
                    }
                    depth -= 1;
                    let val_s = w.slot(depth);
                    w.emit_store_var(idx, val_s);
                    w.emit_free(w.l_v0);
                }
                OP_set_loc0..=OP_set_loc3 | OP_set_loc8 | OP_set_loc => {
                    let idx = match op {
                        OP_set_loc0..=OP_set_loc3 => (op - OP_set_loc0) as u32,
                        OP_set_loc8 => bc[pc + 1] as u32,
                        _ => read_u16(bc, pc + 1) as u32,
                    };
                    let val_s = w.slot(depth - 1);
                    w.emit_dup(val_s);
                    w.emit_load_var(idx);
                    w.local_set(w.l_v0);
                    w.emit_store_var(idx, val_s);
                    w.emit_free(w.l_v0);
                }
                OP_set_loc_uninitialized => {
                    let idx = read_u16(bc, pc + 1) as u32;
                    w.emit_load_var(idx);
                    w.local_set(w.l_v0);
                    w.emit_store_var_const(idx, JS_UNINITIALIZED);
                    w.emit_free(w.l_v0);
                }
                OP_close_loc => {
                    let idx = read_u16(bc, pc + 1) as u32;
                    w.local_get(w.l_ctx);
                    w.u32_const(b as u32);
                    w.local_get(w.l_sf);
                    w.u32_const(idx);
                    w.call(FN_CLOSE_LOC);
                }
                OP_get_arg0..=OP_get_arg3 | OP_get_arg => {
                    let idx = match op {
                        OP_get_arg0..=OP_get_arg3 => (op - OP_get_arg0) as u32,
                        _ => read_u16(bc, pc + 1) as u32,
                    };
                    w.emit_load_arg(idx);
                    w.local_set(w.l_v0);
                    w.emit_dup(w.l_v0);
                    w.local_get(w.l_v0);
                    w.local_set(w.slot(depth));
                    depth += 1;
                }
                OP_put_arg0..=OP_put_arg3 | OP_put_arg => {
                    let idx = match op {
                        OP_put_arg0..=OP_put_arg3 => (op - OP_put_arg0) as u32,
                        _ => read_u16(bc, pc + 1) as u32,
                    };
                    depth -= 1;
                    let val_s = w.slot(depth);
                    w.emit_load_arg(idx);
                    w.local_set(w.l_v0);
                    w.emit_store_arg(idx, val_s);
                    w.emit_free(w.l_v0);
                }
                OP_set_arg0..=OP_set_arg3 | OP_set_arg => {
                    let idx = match op {
                        OP_set_arg0..=OP_set_arg3 => (op - OP_set_arg0) as u32,
                        _ => read_u16(bc, pc + 1) as u32,
                    };
                    let val_s = w.slot(depth - 1);
                    w.emit_dup(val_s);
                    w.emit_load_arg(idx);
                    w.local_set(w.l_v0);
                    w.emit_store_arg(idx, val_s);
                    w.emit_free(w.l_v0);
                }

                // Closure var_refs (inlined directly via var_refs[idx]->pvalue)
                OP_get_var_ref0..=OP_get_var_ref3 | OP_get_var_ref | OP_get_var_ref_check => {
                    let idx = match op {
                        OP_get_var_ref0..=OP_get_var_ref3 => (op - OP_get_var_ref0) as u32,
                        _ => read_u16(bc, pc + 1) as u32,
                    };
                    w.emit_load_var_refs();
                    w.i32_load(idx * 4);
                    w.i32_load(layout.off_vr_pvalue);
                    w.i64_load(0);
                    w.local_set(w.l_v0);
                    if op == OP_get_var_ref_check {
                        w.local_get(w.l_v0);
                        w.i64_const(JS_UNINITIALIZED);
                        w.op(0x51);
                        w.if_(VOID);
                        {
                            w.local_get(w.l_ctx);
                            w.emit_load_var_refs();
                            w.u32_const(idx);
                            w.i32_const(1);
                            w.call(FN_GET_VAR_REF);
                            w.op(0x1a); // drop (always JS_EXCEPTION)
                            w.emit_exception(pc_after, depth);
                        }
                        w.end();
                    }
                    w.emit_dup(w.l_v0);
                    w.local_get(w.l_v0);
                    w.local_set(w.slot(depth));
                    depth += 1;
                }
                OP_put_var_ref0..=OP_put_var_ref3 | OP_put_var_ref | OP_put_var_ref_check => {
                    let idx = match op {
                        OP_put_var_ref0..=OP_put_var_ref3 => (op - OP_put_var_ref0) as u32,
                        _ => read_u16(bc, pc + 1) as u32,
                    };
                    depth -= 1;
                    let val_s = w.slot(depth);
                    w.emit_load_var_refs();
                    w.i32_load(idx * 4);
                    w.i32_load(layout.off_vr_pvalue);
                    w.local_tee(w.l_t1);
                    w.i64_load(0);
                    w.local_set(w.l_v0);
                    if op == OP_put_var_ref_check {
                        w.local_get(w.l_v0);
                        w.i64_const(JS_UNINITIALIZED);
                        w.op(0x51);
                        w.if_(VOID);
                        {
                            w.local_get(w.l_ctx);
                            w.emit_load_var_refs();
                            w.u32_const(idx);
                            w.local_get(val_s);
                            w.i32_const(1);
                            w.call(FN_PUT_VAR_REF);
                            w.op(0x1a); // drop (-1)
                            w.emit_exception(pc_after, depth);
                        }
                        w.end();
                    }
                    w.local_get(w.l_t1);
                    w.local_get(val_s);
                    w.i64_store(0);
                    w.emit_free(w.l_v0);
                }
                OP_set_var_ref0..=OP_set_var_ref3 | OP_set_var_ref => {
                    let idx = match op {
                        OP_set_var_ref0..=OP_set_var_ref3 => (op - OP_set_var_ref0) as u32,
                        _ => read_u16(bc, pc + 1) as u32,
                    };
                    let val_s = w.slot(depth - 1);
                    w.emit_dup(val_s);
                    w.emit_load_var_refs();
                    w.i32_load(idx * 4);
                    w.i32_load(layout.off_vr_pvalue);
                    w.local_tee(w.l_t1);
                    w.i64_load(0);
                    w.local_set(w.l_v0);
                    w.local_get(w.l_t1);
                    w.local_get(val_s);
                    w.i64_store(0);
                    w.emit_free(w.l_v0);
                }

                // Global vars
                OP_get_var_undef | OP_get_var => {
                    let atom = read_u32(bc, pc + 1);
                    w.local_get(w.l_ctx);
                    w.u32_const(atom);
                    w.i32_const(if op == OP_get_var { 1 } else { 0 });
                    w.call(FN_GET_VAR);
                    w.local_set(w.l_v0);
                    w.emit_check_exc(w.l_v0, pc_after, depth);
                    w.local_get(w.l_v0);
                    w.local_set(w.slot(depth));
                    depth += 1;
                }
                OP_put_var | OP_put_var_init => {
                    let atom = read_u32(bc, pc + 1);
                    depth -= 1;
                    let val_s = w.slot(depth);
                    w.local_get(w.l_ctx);
                    w.u32_const(atom);
                    w.local_get(val_s);
                    w.u32_const(if op == OP_put_var_init { 1 } else { 0 });
                    w.call(FN_PUT_VAR);
                    w.if_(VOID);
                    w.emit_exception(pc_after, depth);
                    w.end();
                }

                // Fields (with inline caches!)
                OP_get_field => {
                    let atom = read_u32(bc, pc + 1);
                    let ic_addr = ic_addr_for(pc);
                    let s_obj = w.slot(depth - 1);
                    w.local_get(s_obj);
                    w.local_set(w.l_v0);
                    w.emit_get_field_ic(w.l_v0, ic_addr, atom, pc_after, depth);
                    w.emit_free(w.l_v0);
                    w.local_get(w.l_v1);
                    w.local_set(s_obj);
                }
                OP_get_field2 => {
                    let atom = read_u32(bc, pc + 1);
                    let ic_addr = ic_addr_for(pc);
                    let s_obj = w.slot(depth - 1);
                    w.emit_get_field_ic(s_obj, ic_addr, atom, pc_after, depth);
                    w.local_get(w.l_v1);
                    w.local_set(w.slot(depth));
                    math_hints[depth] = unsafe { qjs_jit_math_hint(ctx, atom) as u8 };
                    depth += 1;
                }
                OP_put_field => {
                    let atom = read_u32(bc, pc + 1);
                    let ic_addr = ic_addr_for(pc);
                    let s_obj = w.slot(depth - 2);
                    let s_val = w.slot(depth - 1);
                    depth -= 2;
                    w.local_get(s_obj);
                    w.local_set(w.l_v0);
                    w.local_get(s_val);
                    w.local_set(w.l_v1);
                    w.block(VOID); // $done
                    {
                        w.local_get(w.l_v0);
                        w.i64_const(32);
                        w.op(0x88);
                        w.op(0xa7);
                        w.u32_const(TAG_OBJECT);
                        w.op(0x46);
                        w.if_(VOID);
                        {
                            w.local_get(w.l_v0);
                            w.op(0xa7);
                            w.local_tee(w.l_t1);
                            w.i32_load(layout.off_obj_shape);
                            w.i64_load(layout.off_shape_jit_id);
                            w.u32_const(ic_addr);
                            w.i64_load(0);
                            w.op(0x51);
                            w.u32_const(ic_addr);
                            w.i32_load(16);
                            w.i32_const(1);
                            w.op(0x46);
                            w.op(0x71);
                            w.local_get(w.l_t1);
                            w.i32_load8_u(layout.off_obj_marked_byte);
                            w.u32_const(layout.jit_marked_mask);
                            w.op(0x71);
                            w.op(0x45);
                            w.op(0x71);
                            w.if_(VOID);
                            {
                                w.local_get(w.l_t1);
                                w.i32_load(layout.off_obj_prop);
                                w.u32_const(ic_addr);
                                w.i32_load(8);
                                w.i32_const(3);
                                w.op(0x74);
                                w.op(0x6a);
                                w.local_tee(w.l_t2);
                                w.i64_load(0);
                                w.local_set(w.l_v2);
                                w.local_get(w.l_t2);
                                w.local_get(w.l_v1);
                                w.i64_store(0);
                                w.emit_free(w.l_v2);
                                w.emit_free(w.l_v0);
                                w.br(2); // -> $done
                            }
                            w.end();
                        }
                        w.end();
                        // Single unified miss fallback
                        w.local_get(w.l_ctx);
                        w.u32_const(ic_addr);
                        w.local_get(w.l_v0);
                        w.local_get(w.l_v1);
                        w.u32_const(atom);
                        w.call(FN_PUT_FIELD_MISS);
                        w.if_(VOID);
                        w.emit_exception(pc_after, depth);
                        w.end();
                    }
                    w.end();
                }
                OP_define_field => {
                    let atom = read_u32(bc, pc + 1);
                    let s_obj = w.slot(depth - 2);
                    let s_val = w.slot(depth - 1);
                    depth -= 1;
                    if let Some(&slot) = obj_templates.define_slot.get(&pc) {
                        w.local_get(s_obj);
                        w.op(0xa7); // i32.wrap_i64 -> JSObject*
                        w.i32_load(layout.off_obj_prop);
                        w.local_get(s_val);
                        w.i64_store(slot * 8);
                    } else {
                        w.local_get(w.l_ctx);
                        w.local_get(s_obj);
                        w.local_get(s_val);
                        w.u32_const(atom);
                        w.call(FN_DEFINE_FIELD);
                        w.if_(VOID);
                        w.emit_exception(pc_after, depth);
                        w.end();
                    }
                }

                // Array length & element access
                OP_get_length => {
                    let s_obj = w.slot(depth - 1);
                    w.local_get(s_obj);
                    w.local_set(w.l_v0);
                    w.local_get(w.l_v0);
                    w.i64_const(32);
                    w.op(0x88);
                    w.op(0xa7);
                    w.local_tee(w.l_t0);
                    w.u32_const(TAG_OBJECT);
                    w.op(0x46);
                    w.if_(VOID);
                    {
                        w.local_get(w.l_v0);
                        w.op(0xa7);
                        w.local_tee(w.l_t1);
                        w.i32_load16_u(layout.off_obj_class_id);
                        w.u32_const(layout.class_id_array);
                        w.op(0x46);
                        w.if_(VOID);
                        {
                            // For any JS_CLASS_ARRAY (fast or sparse, with or without trailing holes),
                            // prop[0].u.value is always the exact numeric `length` JSValue.
                            w.local_get(w.l_t1);
                            w.i32_load(layout.off_obj_prop);
                            w.i64_load(0);
                            w.local_set(w.l_v1);
                        }
                        w.else_();
                        {
                            w.local_get(w.l_ctx);
                            w.local_get(w.l_v0);
                            w.call(FN_GET_LENGTH_SLOW);
                            w.local_set(w.l_v1);
                            w.emit_check_exc(w.l_v1, pc_after, depth);
                        }
                        w.end();
                    }
                    w.else_();
                    {
                        w.local_get(w.l_t0);
                        w.u32_const(TAG_STRING);
                        w.op(0x46);
                        w.if_(VOID);
                        {
                            w.local_get(w.l_v0);
                            w.op(0xa7);
                            w.i32_load(layout.off_str_len);
                            w.i32_const(0x7fff_ffff);
                            w.op(0x71);
                            w.op(0xad);
                            w.local_set(w.l_v1);
                        }
                        w.else_();
                        {
                            w.local_get(w.l_ctx);
                            w.local_get(w.l_v0);
                            w.call(FN_GET_LENGTH_SLOW);
                            w.local_set(w.l_v1);
                            w.emit_check_exc(w.l_v1, pc_after, depth);
                        }
                        w.end();
                    }
                    w.end();
                    w.emit_free(w.l_v0);
                    w.local_get(w.l_v1);
                    w.local_set(s_obj);
                }
                OP_get_array_el | OP_get_array_el2 => {
                    let keep_obj = op == OP_get_array_el2;
                    let s_obj = w.slot(depth - 2);
                    let s_idx = w.slot(depth - 1);
                    w.local_get(s_obj);
                    w.local_set(w.l_v0);
                    w.local_get(s_idx);
                    w.local_set(w.l_v1);
                    w.local_get(w.l_v0);
                    w.i64_const(32);
                    w.op(0x88);
                    w.op(0xa7);
                    w.u32_const(TAG_OBJECT);
                    w.op(0x46);
                    w.local_get(w.l_v1);
                    w.i64_const(32);
                    w.op(0x88);
                    w.op(0x50);
                    w.op(0x71);
                    w.if_(VOID);
                    {
                        w.local_get(w.l_v0);
                        w.op(0xa7);
                        w.local_tee(w.l_t0);
                        w.i32_load16_u(layout.off_obj_class_id);
                        w.u32_const(layout.class_id_array);
                        w.op(0x46);
                        w.local_get(w.l_t0);
                        w.i32_load8_u(layout.off_obj_flags_byte);
                        w.u32_const(layout.fast_array_mask);
                        w.op(0x71);
                        w.i32_const(0);
                        w.op(0x47);
                        w.op(0x71);
                        w.local_get(w.l_v1);
                        w.op(0xa7);
                        w.local_tee(w.l_t1);
                        w.local_get(w.l_t0);
                        w.i32_load(layout.off_obj_arr_count);
                        w.op(0x49);
                        w.op(0x71);
                        w.if_(VOID);
                        {
                            w.local_get(w.l_t0);
                            w.i32_load(layout.off_obj_arr_values);
                            w.local_get(w.l_t1);
                            w.i32_const(3);
                            w.op(0x74);
                            w.op(0x6a);
                            w.i64_load(0);
                            w.local_set(w.l_v2);
                            w.emit_dup(w.l_v2);
                            if !keep_obj {
                                w.emit_free(w.l_v0);
                            }
                        }
                        w.else_();
                        {
                            w.local_get(w.l_ctx);
                            w.local_get(w.l_v0);
                            w.local_get(w.l_v1);
                            w.call(if keep_obj {
                                FN_GET_ARRAY_EL2_SLOW
                            } else {
                                FN_GET_ARRAY_EL_SLOW
                            });
                            w.local_set(w.l_v2);
                            w.emit_check_exc(
                                w.l_v2,
                                pc_after,
                                if keep_obj { depth - 1 } else { depth - 2 },
                            );
                        }
                        w.end();
                    }
                    w.else_();
                    {
                        w.local_get(w.l_ctx);
                        w.local_get(w.l_v0);
                        w.local_get(w.l_v1);
                        w.call(if keep_obj {
                            FN_GET_ARRAY_EL2_SLOW
                        } else {
                            FN_GET_ARRAY_EL_SLOW
                        });
                        w.local_set(w.l_v2);
                        w.emit_check_exc(
                            w.l_v2,
                            pc_after,
                            if keep_obj { depth - 1 } else { depth - 2 },
                        );
                    }
                    w.end();
                    if keep_obj {
                        w.local_get(w.l_v2);
                        w.local_set(s_idx);
                    } else {
                        w.local_get(w.l_v2);
                        w.local_set(s_obj);
                        depth -= 1;
                    }
                }
                OP_put_array_el => {
                    let s_obj = w.slot(depth - 3);
                    let s_idx = w.slot(depth - 2);
                    let s_val = w.slot(depth - 1);
                    depth -= 3;
                    w.local_get(s_obj);
                    w.local_set(w.l_v0);
                    w.local_get(s_idx);
                    w.local_set(w.l_v1);
                    w.local_get(s_val);
                    w.local_set(w.l_v2);
                    w.local_get(w.l_v0);
                    w.i64_const(32);
                    w.op(0x88);
                    w.op(0xa7);
                    w.u32_const(TAG_OBJECT);
                    w.op(0x46);
                    w.local_get(w.l_v1);
                    w.i64_const(32);
                    w.op(0x88);
                    w.op(0x50);
                    w.op(0x71);
                    w.if_(VOID);
                    {
                        w.local_get(w.l_v0);
                        w.op(0xa7);
                        w.local_tee(w.l_t0);
                        w.i32_load16_u(layout.off_obj_class_id);
                        w.u32_const(layout.class_id_array);
                        w.op(0x46);
                        w.local_get(w.l_t0);
                        w.i32_load8_u(layout.off_obj_flags_byte);
                        w.u32_const(layout.fast_array_mask);
                        w.op(0x71);
                        w.i32_const(0);
                        w.op(0x47);
                        w.op(0x71);
                        w.local_get(w.l_v1);
                        w.op(0xa7);
                        w.local_tee(w.l_t1);
                        w.local_get(w.l_t0);
                        w.i32_load(layout.off_obj_arr_count);
                        w.op(0x49);
                        w.op(0x71);
                        w.if_(VOID);
                        {
                            w.local_get(w.l_t0);
                            w.i32_load(layout.off_obj_arr_values);
                            w.local_get(w.l_t1);
                            w.i32_const(3);
                            w.op(0x74);
                            w.op(0x6a);
                            w.local_tee(w.l_t2);
                            w.i64_load(0);
                            w.local_set(w.l_v3);
                            w.local_get(w.l_t2);
                            w.local_get(w.l_v2);
                            w.i64_store(0);
                            w.emit_free(w.l_v3);
                            w.emit_free(w.l_v0);
                        }
                        w.else_();
                        {
                            w.local_get(w.l_ctx);
                            w.local_get(w.l_v0);
                            w.local_get(w.l_v1);
                            w.local_get(w.l_v2);
                            w.call(FN_PUT_ARRAY_EL_SLOW);
                            w.if_(VOID);
                            w.emit_exception(pc_after, depth);
                            w.end();
                        }
                        w.end();
                    }
                    w.else_();
                    {
                        w.local_get(w.l_ctx);
                        w.local_get(w.l_v0);
                        w.local_get(w.l_v1);
                        w.local_get(w.l_v2);
                        w.call(FN_PUT_ARRAY_EL_SLOW);
                        w.if_(VOID);
                        w.emit_exception(pc_after, depth);
                        w.end();
                    }
                    w.end();
                }

                // Arithmetic (deduplicated single slow path)
                OP_add | OP_sub | OP_mul | OP_div => {
                    let s_a = w.slot(depth - 2);
                    let s_b = w.slot(depth - 1);
                    depth -= 1;
                    w.local_get(s_a);
                    w.local_set(w.l_v0);
                    w.local_get(s_b);
                    w.local_set(w.l_v1);
                    w.block(VOID); // $done
                    {
                        w.emit_try_unbox_f64(w.l_v0, w.f0);
                        w.if_(VOID);
                        {
                            w.emit_try_unbox_f64(w.l_v1, w.f1);
                            w.if_(VOID);
                            {
                                if op == OP_add || op == OP_sub {
                                    w.local_get(w.l_v0);
                                    w.local_get(w.l_v1);
                                    w.op(0x84);
                                    w.i64_const(32);
                                    w.op(0x88);
                                    w.op(0x50);
                                    w.if_(I64);
                                    {
                                        w.local_get(w.l_v0);
                                        w.op(0xa7);
                                        w.op(0xac);
                                        w.local_get(w.l_v1);
                                        w.op(0xa7);
                                        w.op(0xac);
                                        w.op(if op == OP_add { 0x7c } else { 0x7d });
                                        w.local_tee(w.l_v2);
                                        w.op(0xa7);
                                        w.op(0xac);
                                        w.local_get(w.l_v2);
                                        w.op(0x51);
                                        w.if_(I64);
                                        {
                                            w.local_get(w.l_v2);
                                            w.i64_const(0xffff_ffff);
                                            w.op(0x83);
                                        }
                                        w.else_();
                                        {
                                            w.local_get(w.l_v2);
                                            w.op(0xb9);
                                            w.local_set(w.f0);
                                            w.emit_box_f64(w.f0);
                                        }
                                        w.end();
                                    }
                                    w.else_();
                                    {
                                        w.local_get(w.f0);
                                        w.local_get(w.f1);
                                        w.op(if op == OP_add { 0xa0 } else { 0xa1 });
                                        w.local_set(w.f0);
                                        w.emit_box_f64(w.f0);
                                    }
                                    w.end();
                                } else {
                                    w.local_get(w.f0);
                                    w.local_get(w.f1);
                                    w.op(if op == OP_mul { 0xa2 } else { 0xa3 });
                                    w.local_set(w.f0);
                                    w.emit_box_f64(w.f0);
                                }
                                w.local_set(s_a);
                                w.br(2); // -> $done
                            }
                            w.end();
                        }
                        w.end();
                        // Single unified slow fallback
                        w.local_get(w.l_ctx);
                        w.local_get(w.l_v0);
                        w.local_get(w.l_v1);
                        if op == OP_add {
                            w.call(FN_ADD_SLOW);
                        } else {
                            w.i32_const(op as i32);
                            w.call(FN_ARITH_SLOW);
                        }
                        w.local_set(w.l_v2);
                        w.emit_check_exc(w.l_v2, pc_after, depth - 1);
                        w.local_get(w.l_v2);
                        w.local_set(s_a);
                    }
                    w.end();
                }
                OP_mod | OP_pow => {
                    let s_a = w.slot(depth - 2);
                    let s_b = w.slot(depth - 1);
                    depth -= 1;
                    w.local_get(w.l_ctx);
                    w.local_get(s_a);
                    w.local_get(s_b);
                    w.i32_const(op as i32);
                    w.call(FN_ARITH_SLOW);
                    w.local_set(w.l_v0);
                    w.emit_check_exc(w.l_v0, pc_after, depth - 1);
                    w.local_get(w.l_v0);
                    w.local_set(s_a);
                }
                OP_shl | OP_sar | OP_shr | OP_and | OP_or | OP_xor => {
                    let s_a = w.slot(depth - 2);
                    let s_b = w.slot(depth - 1);
                    depth -= 1;
                    w.local_get(s_a);
                    w.local_set(w.l_v0);
                    w.local_get(s_b);
                    w.local_set(w.l_v1);
                    w.local_get(w.l_v0);
                    w.local_get(w.l_v1);
                    w.op(0x84);
                    w.i64_const(32);
                    w.op(0x88);
                    w.op(0x50);
                    w.if_(VOID);
                    {
                        w.local_get(w.l_v0);
                        w.op(0xa7);
                        w.local_get(w.l_v1);
                        w.op(0xa7);
                        match op {
                            OP_shl => w.op(0x74),
                            OP_sar => w.op(0x75),
                            OP_shr => w.op(0x76),
                            OP_and => w.op(0x71),
                            OP_or => w.op(0x72),
                            OP_xor => w.op(0x73),
                            _ => unreachable!(),
                        }
                        if op == OP_shr {
                            w.local_tee(w.l_t0);
                            w.i32_const(0);
                            w.op(0x4e);
                            w.if_(I64);
                            w.local_get(w.l_t0);
                            w.op(0xad);
                            w.else_();
                            w.local_get(w.l_t0);
                            w.op(0xb8);
                            w.local_set(w.f0);
                            w.emit_box_f64(w.f0);
                            w.end();
                        } else {
                            w.op(0xad);
                        }
                        w.local_set(s_a);
                    }
                    w.else_();
                    {
                        w.local_get(w.l_ctx);
                        w.local_get(w.l_v0);
                        w.local_get(w.l_v1);
                        w.i32_const(op as i32);
                        w.call(FN_ARITH_SLOW);
                        w.local_set(w.l_v2);
                        w.emit_check_exc(w.l_v2, pc_after, depth - 1);
                        w.local_get(w.l_v2);
                        w.local_set(s_a);
                    }
                    w.end();
                }

                // Unary & loc inc/dec/add
                OP_neg | OP_plus | OP_inc | OP_dec | OP_not | OP_typeof => {
                    let s = w.slot(depth - 1);
                    w.local_get(s);
                    w.local_set(w.l_v0);
                    if op == OP_inc || op == OP_dec {
                        w.local_get(w.l_v0);
                        w.i64_const(32);
                        w.op(0x88);
                        w.op(0x50);
                        w.if_(VOID);
                        {
                            w.local_get(w.l_v0);
                            w.op(0xa7);
                            w.op(0xac);
                            w.i64_const(1);
                            w.op(if op == OP_inc { 0x7c } else { 0x7d });
                            w.local_tee(w.l_v1);
                            w.op(0xa7);
                            w.op(0xac);
                            w.local_get(w.l_v1);
                            w.op(0x51);
                            w.if_(I64);
                            w.local_get(w.l_v1);
                            w.i64_const(0xffff_ffff);
                            w.op(0x83);
                            w.else_();
                            w.local_get(w.l_v1);
                            w.op(0xb9);
                            w.local_set(w.f0);
                            w.emit_box_f64(w.f0);
                            w.end();
                            w.local_set(s);
                        }
                        w.else_();
                        {
                            w.local_get(w.l_ctx);
                            w.local_get(w.l_v0);
                            w.i32_const(op as i32);
                            w.call(FN_UNARY_SLOW);
                            w.local_set(w.l_v1);
                            w.emit_check_exc(w.l_v1, pc_after, depth - 1);
                            w.local_get(w.l_v1);
                            w.local_set(s);
                        }
                        w.end();
                    } else if op == OP_neg {
                        w.emit_try_unbox_f64(w.l_v0, w.f0);
                        w.if_(VOID);
                        w.local_get(w.f0);
                        w.op(0x9a);
                        w.local_set(w.f0);
                        w.emit_box_f64(w.f0);
                        w.local_set(s);
                        w.else_();
                        w.local_get(w.l_ctx);
                        w.local_get(w.l_v0);
                        w.i32_const(op as i32);
                        w.call(FN_UNARY_SLOW);
                        w.local_set(w.l_v1);
                        w.emit_check_exc(w.l_v1, pc_after, depth - 1);
                        w.local_get(w.l_v1);
                        w.local_set(s);
                        w.end();
                    } else {
                        w.local_get(w.l_ctx);
                        w.local_get(w.l_v0);
                        w.i32_const(op as i32);
                        w.call(FN_UNARY_SLOW);
                        w.local_set(w.l_v1);
                        w.emit_check_exc(w.l_v1, pc_after, depth - 1);
                        w.local_get(w.l_v1);
                        w.local_set(s);
                    }
                }
                OP_post_inc | OP_post_dec => {
                    let s = w.slot(depth - 1);
                    w.local_get(s);
                    w.local_set(w.l_v0);
                    w.local_get(w.l_v0);
                    w.i64_const(32);
                    w.op(0x88);
                    w.op(0x50);
                    w.if_(VOID);
                    {
                        w.local_get(w.l_v0);
                        w.op(0xa7);
                        w.op(0xac);
                        w.i64_const(1);
                        w.op(if op == OP_post_inc { 0x7c } else { 0x7d });
                        w.local_tee(w.l_v1);
                        w.op(0xa7);
                        w.op(0xac);
                        w.local_get(w.l_v1);
                        w.op(0x51);
                        w.if_(I64);
                        w.local_get(w.l_v1);
                        w.i64_const(0xffff_ffff);
                        w.op(0x83);
                        w.else_();
                        w.local_get(w.l_v1);
                        w.op(0xb9);
                        w.local_set(w.f0);
                        w.emit_box_f64(w.f0);
                        w.end();
                        w.local_set(w.slot(depth));
                    }
                    w.else_();
                    {
                        w.local_get(w.l_ctx);
                        w.local_get(w.l_v0);
                        w.i32_const(if op == OP_post_dec { 1 } else { 0 });
                        w.local_get(w.l_stack_buf);
                        w.call(FN_POST_INC_DEC);
                        w.if_(VOID);
                        w.emit_exception(pc_after, depth - 1);
                        w.end();
                        w.local_get(w.l_stack_buf);
                        w.i64_load(0);
                        w.local_set(s);
                        w.local_get(w.l_stack_buf);
                        w.i64_load(8);
                        w.local_set(w.slot(depth));
                    }
                    w.end();
                    depth += 1;
                }
                OP_inc_loc | OP_dec_loc => {
                    let idx = bc[pc + 1] as u32;
                    w.emit_load_var(idx);
                    w.local_set(w.l_v0);
                    w.local_get(w.l_v0);
                    w.i64_const(32);
                    w.op(0x88);
                    w.op(0x50);
                    w.if_(VOID);
                    {
                        w.local_get(w.l_v0);
                        w.op(0xa7);
                        w.op(0xac);
                        w.i64_const(1);
                        w.op(if op == OP_inc_loc { 0x7c } else { 0x7d });
                        w.local_tee(w.l_v1);
                        w.op(0xa7);
                        w.op(0xac);
                        w.local_get(w.l_v1);
                        w.op(0x51);
                        w.if_(I64);
                        w.local_get(w.l_v1);
                        w.i64_const(0xffff_ffff);
                        w.op(0x83);
                        w.else_();
                        w.local_get(w.l_v1);
                        w.op(0xb9);
                        w.local_set(w.f0);
                        w.emit_box_f64(w.f0);
                        w.end();
                        w.local_set(w.l_v1);
                        w.emit_store_var(idx, w.l_v1);
                    }
                    w.else_();
                    {
                        w.local_get(w.l_ctx);
                        w.local_get(w.l_v0);
                        w.i32_const(if op == OP_inc_loc {
                            OP_inc as i32
                        } else {
                            OP_dec as i32
                        });
                        w.call(FN_UNARY_SLOW);
                        w.local_set(w.l_v1);
                        w.local_get(w.l_v1);
                        w.i64_const(JS_EXCEPTION);
                        w.op(0x51);
                        w.if_(VOID);
                        w.emit_store_var_const(idx, JS_UNDEFINED);
                        w.emit_exception(pc_after, depth);
                        w.end();
                        w.emit_store_var(idx, w.l_v1);
                    }
                    w.end();
                }
                OP_add_loc => {
                    let idx = bc[pc + 1] as u32;
                    depth -= 1;
                    let s_rhs = w.slot(depth);
                    w.emit_load_var(idx);
                    w.local_set(w.l_v0);
                    w.local_get(s_rhs);
                    w.local_set(w.l_v1);
                    w.block(VOID); // $done
                    {
                        w.emit_try_unbox_f64(w.l_v0, w.f0);
                        w.if_(VOID);
                        w.emit_try_unbox_f64(w.l_v1, w.f1);
                        w.if_(VOID);
                        w.local_get(w.f0);
                        w.local_get(w.f1);
                        w.op(0xa0);
                        w.local_set(w.f0);
                        w.emit_box_f64(w.f0);
                        w.local_set(w.l_v2);
                        w.emit_store_var(idx, w.l_v2);
                        w.br(2); // -> $done
                        w.end();
                        w.end();
                        w.local_get(w.l_ctx);
                        w.local_get(w.l_v0);
                        w.local_get(w.l_v1);
                        w.call(FN_ADD_SLOW);
                        w.local_set(w.l_v2);
                        w.local_get(w.l_v2);
                        w.i64_const(JS_EXCEPTION);
                        w.op(0x51);
                        w.if_(VOID);
                        w.emit_store_var_const(idx, JS_UNDEFINED);
                        w.emit_exception(pc_after, depth);
                        w.end();
                        w.emit_store_var(idx, w.l_v2);
                    }
                    w.end();
                }

                // Comparisons (deduplicated single slow path)
                OP_lt | OP_lte | OP_gt | OP_gte | OP_eq | OP_neq | OP_strict_eq | OP_strict_neq => {
                    let s_a = w.slot(depth - 2);
                    let s_b = w.slot(depth - 1);
                    depth -= 1;
                    w.local_get(s_a);
                    w.local_set(w.l_v0);
                    w.local_get(s_b);
                    w.local_set(w.l_v1);
                    w.block(VOID); // $done
                    {
                        w.emit_try_unbox_f64(w.l_v0, w.f0);
                        w.if_(VOID);
                        {
                            w.emit_try_unbox_f64(w.l_v1, w.f1);
                            w.if_(VOID);
                            {
                                w.local_get(w.f0);
                                w.local_get(w.f1);
                                match op {
                                    OP_lt => w.op(0x63),
                                    OP_lte => w.op(0x65),
                                    OP_gt => w.op(0x64),
                                    OP_gte => w.op(0x66),
                                    OP_eq | OP_strict_eq => w.op(0x61),
                                    OP_neq | OP_strict_neq => w.op(0x62),
                                    _ => unreachable!(),
                                }
                                w.emit_box_bool_from_top();
                                w.local_set(s_a);
                                w.br(2); // -> $done
                            }
                            w.end();
                        }
                        w.end();
                        w.local_get(w.l_ctx);
                        w.local_get(w.l_v0);
                        w.local_get(w.l_v1);
                        w.i32_const(op as i32);
                        w.call(FN_REL_SLOW);
                        w.local_set(w.l_v2);
                        w.emit_check_exc(w.l_v2, pc_after, depth - 1);
                        w.local_get(w.l_v2);
                        w.local_set(s_a);
                    }
                    w.end();
                }
                OP_in | OP_instanceof => {
                    let s_a = w.slot(depth - 2);
                    let s_b = w.slot(depth - 1);
                    depth -= 1;
                    w.local_get(w.l_ctx);
                    w.local_get(s_a);
                    w.local_get(s_b);
                    w.i32_const(op as i32);
                    w.call(FN_REL_SLOW);
                    w.local_set(w.l_v0);
                    w.emit_check_exc(w.l_v0, pc_after, depth - 1);
                    w.local_get(w.l_v0);
                    w.local_set(s_a);
                }
                OP_lnot => {
                    let s = w.slot(depth - 1);
                    w.local_get(s);
                    w.local_set(w.l_v0);
                    w.emit_to_bool_free(w.l_v0, pc_after, depth - 1);
                    w.op(0x45);
                    w.emit_box_bool_from_top();
                    w.local_set(s);
                }
                OP_is_undefined | OP_is_null | OP_is_undefined_or_null => {
                    let s = w.slot(depth - 1);
                    w.local_get(s);
                    w.local_set(w.l_v0);
                    match op {
                        OP_is_undefined => {
                            w.local_get(w.l_v0);
                            w.i64_const(JS_UNDEFINED);
                            w.op(0x51);
                        }
                        OP_is_null => {
                            w.local_get(w.l_v0);
                            w.i64_const(JS_NULL);
                            w.op(0x51);
                        }
                        _ => {
                            w.local_get(w.l_v0);
                            w.i64_const(JS_UNDEFINED);
                            w.op(0x51);
                            w.local_get(w.l_v0);
                            w.i64_const(JS_NULL);
                            w.op(0x51);
                            w.op(0x72);
                        }
                    }
                    w.local_set(w.l_t3);
                    w.emit_free(w.l_v0);
                    w.local_get(w.l_t3);
                    w.emit_box_bool_from_top();
                    w.local_set(s);
                }
                OP_delete => {
                    let s_a = w.slot(depth - 2);
                    let s_b = w.slot(depth - 1);
                    depth -= 1;
                    w.local_get(w.l_ctx);
                    w.local_get(s_a);
                    w.local_get(s_b);
                    w.call(FN_DELETE);
                    w.local_set(w.l_v0);
                    w.emit_check_exc(w.l_v0, pc_after, depth - 1);
                    w.local_get(w.l_v0);
                    w.local_set(s_a);
                }
                OP_to_object => {
                    let s = w.slot(depth - 1);
                    w.local_get(w.l_ctx);
                    w.local_get(s);
                    w.call(FN_TO_OBJECT);
                    w.local_set(w.l_v0);
                    w.emit_check_exc(w.l_v0, pc_after, depth - 1);
                    w.local_get(w.l_v0);
                    w.local_set(s);
                }

                // Calls (with direct JIT-to-JIT fast path!)
                OP_call0..=OP_call3 | OP_call | OP_tail_call => {
                    let argc = match op {
                        OP_call0..=OP_call3 => (op - OP_call0) as usize,
                        _ => read_u16(bc, pc + 1) as usize,
                    };
                    let is_tail = op == OP_tail_call;
                    let site = if argc <= 4 && !is_tail {
                        call_sites
                            .binary_search_by_key(&pc, |s| s.pc)
                            .ok()
                            .map(|i| &call_sites[i])
                    } else {
                        None
                    };
                    depth = w.emit_call_op(
                        false,
                        is_tail,
                        argc,
                        pc_after,
                        depth,
                        0,
                        site.map_or(0, |s| s.ic_addr),
                        site.and_then(|s| s.direct),
                    );
                    if is_tail {
                        terminated = true;
                        break;
                    }
                }
                OP_call_method | OP_tail_call_method => {
                    let argc = read_u16(bc, pc + 1) as usize;
                    let is_tail = op == OP_tail_call_method;
                    let hint = if depth >= argc + 2 {
                        math_hints[depth - argc - 1]
                    } else {
                        0
                    };
                    let site = if argc <= 4 && !is_tail {
                        call_sites
                            .binary_search_by_key(&pc, |s| s.pc)
                            .ok()
                            .map(|i| &call_sites[i])
                    } else {
                        None
                    };
                    depth = w.emit_call_op(
                        true,
                        is_tail,
                        argc,
                        pc_after,
                        depth,
                        hint,
                        site.map_or(0, |s| s.ic_addr),
                        site.and_then(|s| s.direct),
                    );
                    if is_tail {
                        terminated = true;
                        break;
                    }
                }
                OP_call_constructor => {
                    let argc = read_u16(bc, pc + 1) as usize;
                    let base = depth - argc - 2;
                    let s_fn = w.slot(base);
                    let s_nt = w.slot(base + 1);
                    for k in 0..argc {
                        w.local_get(w.l_stack_buf);
                        w.local_get(w.slot(base + 2 + k));
                        w.i64_store((k * 8) as u32);
                    }
                    w.local_get(w.l_ctx);
                    w.local_get(w.l_sf);
                    w.u32_const(info.bc_buf as u32 + pc_after as u32);
                    w.local_get(s_fn);
                    w.local_get(s_nt);
                    w.i32_const(argc as i32);
                    w.local_get(w.l_stack_buf);
                    w.call(FN_CALL_CTOR);
                    w.local_set(w.l_v0);
                    for k in 0..argc {
                        w.local_get(w.l_stack_buf);
                        w.i64_load((k * 8) as u32);
                        w.local_set(w.slot(base + 2 + k));
                    }
                    w.emit_check_exc(w.l_v0, pc_after, depth);
                    w.emit_free(s_fn);
                    w.emit_free(s_nt);
                    for k in 0..argc {
                        let sa = w.slot(base + 2 + k);
                        w.emit_free(sa);
                    }
                    w.local_get(w.l_v0);
                    w.local_set(s_fn);
                    depth = base + 1;
                }

                // Iterators
                OP_for_of_start => {
                    let base = depth - 1;
                    let s_obj = w.slot(base);
                    w.i32_const(0);
                    w.local_set(w.l_t3); // fast = 0
                                         // Check epoch + ctx + TAG_OBJECT
                    w.u32_const(layout.proto_epoch_addr);
                    w.i32_load(0);
                    w.u32_const(layout.arr_iter_ok_epoch_addr);
                    w.i32_load(0);
                    w.op(0x46); // i32.eq
                    w.local_get(w.l_ctx);
                    w.u32_const(layout.arr_iter_ctx_addr);
                    w.i32_load(0);
                    w.op(0x46);
                    w.op(0x71); // i32.and
                    w.local_get(s_obj);
                    w.i64_const(32);
                    w.op(0x88);
                    w.op(0xa7);
                    w.u32_const(TAG_OBJECT);
                    w.op(0x46);
                    w.op(0x71);
                    w.if_(VOID);
                    {
                        w.local_get(s_obj);
                        w.op(0xa7);
                        w.local_tee(w.l_t0); // p
                        w.i32_load16_u(layout.off_obj_class_id);
                        w.u32_const(layout.class_id_array);
                        w.op(0x46);
                        w.local_get(w.l_t0);
                        w.i32_load8_u(layout.off_obj_flags_byte);
                        w.u32_const(layout.fast_array_mask);
                        w.op(0x71);
                        w.i32_const(0);
                        w.op(0x47); // != 0
                        w.op(0x71);
                        w.if_(VOID);
                        {
                            w.local_get(w.l_t0);
                            w.i32_load(layout.off_obj_shape);
                            w.local_tee(w.l_t1); // shape
                            w.i32_load(layout.off_shape_proto);
                            w.u32_const(layout.arr_iter_proto_addr);
                            w.i32_load(0);
                            w.op(0x46);
                            w.local_get(w.l_t1);
                            w.i32_load(layout.off_shape_prop_count);
                            w.i32_const(1);
                            w.op(0x46); // only `length` own prop (no own Symbol.iterator)
                            w.op(0x71);
                            w.if_(VOID);
                            {
                                w.i32_const(1);
                                w.local_set(w.l_t3);
                                // Zero-alloc fast-array iterator: [arr, CATCH_OFFSET(0), CATCH_OFFSET(0)]
                                w.i64_const(JS_CATCH_OFFSET_0);
                                w.local_set(w.slot(base + 1));
                                w.i64_const(JS_CATCH_OFFSET_0);
                                w.local_set(w.slot(base + 2));
                            }
                            w.end();
                        }
                        w.end();
                    }
                    w.end();

                    w.local_get(w.l_t3);
                    w.op(0x45); // i32.eqz -> slow path
                    w.if_(VOID);
                    {
                        w.local_get(w.l_stack_buf);
                        w.local_get(w.slot(base));
                        w.i64_store(0);
                        w.local_get(w.l_ctx);
                        w.local_get(w.l_stack_buf);
                        w.call(FN_FOR_OF_START);
                        w.if_(VOID);
                        w.emit_exception(pc_after, base);
                        w.end();
                        for k in 0..3 {
                            w.local_get(w.l_stack_buf);
                            w.i64_load((k * 8) as u32);
                            w.local_set(w.slot(base + k));
                        }
                    }
                    w.end();
                    depth = base + 3;
                }
                OP_for_of_next => {
                    let off_arg = bc[pc + 1] as usize;
                    let iter_base = depth - 3 - off_arg;
                    let s_iter = w.slot(iter_base);
                    let s_next = w.slot(iter_base + 1);

                    w.i32_const(0);
                    w.local_set(w.l_t3); // fast = 0
                                         // Check fast-array sentinel + epoch + ctx
                    w.local_get(s_next);
                    w.i64_const(32);
                    w.op(0x88);
                    w.op(0xa7);
                    w.u32_const(TAG_CATCH_OFFSET);
                    w.op(0x46);
                    w.u32_const(layout.proto_epoch_addr);
                    w.i32_load(0);
                    w.u32_const(layout.arr_iter_ok_epoch_addr);
                    w.i32_load(0);
                    w.op(0x46);
                    w.op(0x71);
                    w.local_get(w.l_ctx);
                    w.u32_const(layout.arr_iter_ctx_addr);
                    w.i32_load(0);
                    w.op(0x46);
                    w.op(0x71);
                    w.if_(VOID);
                    {
                        w.local_get(s_iter);
                        w.op(0xa7);
                        w.local_tee(w.l_t0); // arr
                        w.i32_load8_u(layout.off_obj_flags_byte);
                        w.u32_const(layout.fast_array_mask);
                        w.op(0x71);
                        w.i32_const(0);
                        w.op(0x47);
                        w.if_(VOID);
                        {
                            // Verify prop[0].u.value == JS_MKVAL(TAG_INT=0, count)
                            w.local_get(w.l_t0);
                            w.i32_load(layout.off_obj_arr_count);
                            w.local_tee(w.l_t2); // count
                            w.op(0xad); // i64.extend_i32_u
                            w.local_get(w.l_t0);
                            w.i32_load(layout.off_obj_prop);
                            w.i64_load(0);
                            w.op(0x51); // i64.eq
                            w.if_(VOID);
                            {
                                w.i32_const(1);
                                w.local_set(w.l_t3); // handled!
                                w.local_get(s_next);
                                w.op(0xa7);
                                w.local_tee(w.l_t1); // idx
                                w.local_get(w.l_t2); // count
                                w.op(0x49); // i32.lt_u
                                w.if_(VOID);
                                {
                                    // val = arr->u.array.u.values[idx]
                                    w.local_get(w.l_t0);
                                    w.i32_load(layout.off_obj_arr_values);
                                    w.local_get(w.l_t1);
                                    w.i32_const(3);
                                    w.op(0x74); // shl 3
                                    w.op(0x6a);
                                    w.i64_load(0);
                                    w.local_set(w.l_v0);
                                    // s_next = CATCH_OFFSET(idx + 1)
                                    w.local_get(w.l_t1);
                                    w.i32_const(1);
                                    w.op(0x6a);
                                    w.op(0xad); // i64.extend_i32_u
                                    w.i64_const(JS_CATCH_OFFSET_0);
                                    w.op(0x84); // i64.or
                                    w.local_set(s_next);
                                    // Dup val inline (clobbers l_t0 only)
                                    w.emit_dup(w.l_v0);
                                    w.local_get(w.l_v0);
                                    w.local_set(w.slot(depth));
                                    w.i64_const(JS_FALSE);
                                    w.local_set(w.slot(depth + 1));
                                }
                                w.else_();
                                {
                                    // Done! Free arr, clear iterator slots
                                    w.emit_free(s_iter);
                                    w.i64_const(JS_UNDEFINED);
                                    w.local_set(s_iter);
                                    w.i64_const(JS_UNDEFINED);
                                    w.local_set(s_next);
                                    w.i64_const(JS_UNDEFINED);
                                    w.local_set(w.slot(depth));
                                    w.i64_const(JS_TRUE);
                                    w.local_set(w.slot(depth + 1));
                                }
                                w.end();
                            }
                            w.end();
                        }
                        w.end();
                    }
                    w.end();

                    w.local_get(w.l_t3);
                    w.op(0x45); // i32.eqz -> slow path
                    w.if_(VOID);
                    {
                        for k in 0..3 {
                            w.local_get(w.l_stack_buf);
                            w.local_get(w.slot(iter_base + k));
                            w.i64_store((k * 8) as u32);
                        }
                        w.local_get(w.l_ctx);
                        w.local_get(w.l_stack_buf);
                        w.local_get(w.l_stack_buf);
                        w.i32_const(24);
                        w.op(0x6a);
                        w.call(FN_FOR_OF_NEXT);
                        w.local_set(w.l_t0);
                        for k in 0..3 {
                            w.local_get(w.l_stack_buf);
                            w.i64_load((k * 8) as u32);
                            w.local_set(w.slot(iter_base + k));
                        }
                        w.local_get(w.l_t0);
                        w.if_(VOID);
                        w.emit_exception(pc_after, depth);
                        w.end();
                        w.local_get(w.l_stack_buf);
                        w.i64_load(24);
                        w.local_set(w.slot(depth));
                        w.local_get(w.l_stack_buf);
                        w.i64_load(32);
                        w.local_set(w.slot(depth + 1));
                    }
                    w.end();
                    depth += 2;
                }
                OP_iterator_close => {
                    let base = depth - 3;
                    let s_iter = w.slot(base);
                    let s_next = w.slot(base + 1);
                    // Fast path 1: already exhausted (iter == UNDEFINED && next == UNDEFINED) -> no-op!
                    w.local_get(s_iter);
                    w.i64_const(JS_UNDEFINED);
                    w.op(0x51);
                    w.local_get(s_next);
                    w.i64_const(JS_UNDEFINED);
                    w.op(0x51);
                    w.op(0x71);
                    w.if_(VOID);
                    {
                        // Nothing to close or free!
                    }
                    w.else_();
                    {
                        // Fast path 2: active fast-array sentinel with valid epoch -> just free(arr)!
                        w.local_get(s_next);
                        w.i64_const(32);
                        w.op(0x88);
                        w.op(0xa7);
                        w.u32_const(TAG_CATCH_OFFSET);
                        w.op(0x46);
                        w.u32_const(layout.proto_epoch_addr);
                        w.i32_load(0);
                        w.u32_const(layout.arr_iter_ok_epoch_addr);
                        w.i32_load(0);
                        w.op(0x46);
                        w.op(0x71);
                        w.local_get(w.l_ctx);
                        w.u32_const(layout.arr_iter_ctx_addr);
                        w.i32_load(0);
                        w.op(0x46);
                        w.op(0x71);
                        w.if_(VOID);
                        {
                            w.emit_free(s_iter);
                        }
                        w.else_();
                        {
                            for k in 0..3 {
                                w.local_get(w.l_stack_buf);
                                w.local_get(w.slot(base + k));
                                w.i64_store((k * 8) as u32);
                            }
                            w.local_get(w.l_ctx);
                            w.local_get(w.l_stack_buf);
                            w.call(FN_ITER_CLOSE);
                            w.if_(VOID);
                            w.emit_exception(pc_after, base);
                            w.end();
                        }
                        w.end();
                    }
                    w.end();
                    depth = base;
                }
                OP_for_in_start => {
                    let s = w.slot(depth - 1);
                    w.local_get(w.l_ctx);
                    w.local_get(s);
                    w.call(FN_FOR_IN_START);
                    w.local_set(w.l_v0);
                    w.emit_check_exc(w.l_v0, pc_after, depth - 1);
                    w.local_get(w.l_v0);
                    w.local_set(s);
                }
                OP_for_in_next => {
                    let s = w.slot(depth - 1);
                    w.local_get(w.l_ctx);
                    w.local_get(s);
                    w.local_get(w.l_stack_buf);
                    w.call(FN_FOR_IN_NEXT);
                    w.if_(VOID);
                    w.emit_exception(pc_after, depth);
                    w.end();
                    w.local_get(w.l_stack_buf);
                    w.i64_load(0);
                    w.local_set(w.slot(depth));
                    w.local_get(w.l_stack_buf);
                    w.i64_load(8);
                    w.local_set(w.slot(depth + 1));
                    depth += 2;
                }

                // Control flow
                OP_goto | OP_goto8 | OP_goto16 => {
                    let tgt = branch_target(bc, pc, op).unwrap();
                    let tgt_bb = pc_to_bb[tgt];
                    if tgt <= pc {
                        w.emit_poll_interrupts(pc_after, depth);
                    }
                    if tgt_bb as usize != bb_idx + 1 {
                        if stackify.is_some() {
                            let bd = lookup_cf_bd(&cf_stack, bb_idx, tgt_bb as usize);
                            w.br(w.block_depth - bd);
                        } else {
                            w.i32_const(tgt_bb);
                            w.local_set(w.l_bb);
                            w.br(dispatch_depth);
                        }
                    }
                    terminated = true;
                    break;
                }
                OP_if_false | OP_if_false8 | OP_if_true | OP_if_true8 => {
                    let tgt = branch_target(bc, pc, op).unwrap();
                    let tgt_bb = pc_to_bb[tgt];
                    depth -= 1;
                    let s_cond = w.slot(depth);
                    w.local_get(s_cond);
                    w.local_set(w.l_v0);
                    w.emit_to_bool_free(w.l_v0, pc_after, depth);
                    if op == OP_if_false || op == OP_if_false8 {
                        w.op(0x45);
                    }
                    if stackify.is_some() {
                        if tgt_bb as usize == bb_idx + 1 {
                            w.op(0x1a); // drop cond, fall through
                        } else if tgt <= pc {
                            w.if_(VOID);
                            w.emit_poll_interrupts(pc_after, depth);
                            let bd = lookup_cf_bd(&cf_stack, bb_idx, tgt_bb as usize);
                            w.br(w.block_depth - bd);
                            w.end();
                        } else {
                            let bd = lookup_cf_bd(&cf_stack, bb_idx, tgt_bb as usize);
                            w.br_if(w.block_depth - bd);
                        }
                    } else {
                        w.if_(VOID);
                        if tgt <= pc {
                            w.emit_poll_interrupts(pc_after, depth);
                        }
                        w.i32_const(tgt_bb);
                        w.local_set(w.l_bb);
                        w.br(dispatch_depth + 1);
                        w.end();
                    }
                    terminated = true;
                    break;
                }
                OP_return => {
                    depth -= 1;
                    let s_ret = w.slot(depth);
                    w.emit_done(s_ret, depth);
                    terminated = true;
                    break;
                }
                OP_return_undef => {
                    w.i64_const(JS_UNDEFINED);
                    w.local_set(w.l_v0);
                    w.emit_done(w.l_v0, depth);
                    terminated = true;
                    break;
                }
                OP_check_ctor => {
                    w.local_get(w.l_js);
                    w.i64_load(layout.off_js_new_target);
                    w.i64_const(JS_UNDEFINED);
                    w.op(0x51);
                    w.if_(VOID);
                    w.emit_deopt(pc, depth);
                    w.end();
                }
                OP_special_object => {
                    let arg = bc[pc + 1] as u32;
                    w.local_get(w.l_ctx);
                    w.local_get(w.l_js);
                    w.u32_const(arg);
                    w.call(FN_SPECIAL_OBJECT);
                    w.local_set(w.l_v0);
                    w.emit_check_exc(w.l_v0, pc_after, depth);
                    w.local_get(w.l_v0);
                    w.local_set(w.slot(depth));
                    depth += 1;
                }
                OP_rest => {
                    let first = read_u16(bc, pc + 1) as u32;
                    w.local_get(w.l_ctx);
                    w.local_get(w.l_js);
                    w.u32_const(first);
                    w.call(FN_REST);
                    w.local_set(w.l_v0);
                    w.emit_check_exc(w.l_v0, pc_after, depth);
                    w.local_get(w.l_v0);
                    w.local_set(w.slot(depth));
                    depth += 1;
                }
                OP_to_propkey => {
                    let s = w.slot(depth - 1);
                    w.local_get(s);
                    w.local_set(w.l_v0);
                    w.local_get(w.l_v0);
                    w.i64_const(32);
                    w.op(0x88);
                    w.op(0xa7);
                    w.local_tee(w.l_t0);
                    w.op(0x45);
                    w.local_get(w.l_t0);
                    w.u32_const(TAG_STRING);
                    w.op(0x46);
                    w.op(0x72);
                    w.local_get(w.l_t0);
                    w.u32_const(0xffff_fff8);
                    w.op(0x46);
                    w.op(0x72);
                    w.op(0x45);
                    w.if_(VOID);
                    w.local_get(w.l_ctx);
                    w.local_get(w.l_v0);
                    w.call(FN_TO_PROPKEY);
                    w.local_set(w.l_v1);
                    w.emit_check_exc(w.l_v1, pc_after, depth - 1);
                    w.local_get(w.l_v1);
                    w.local_set(s);
                    w.end();
                }
                OP_check_brand => {
                    let s_obj = w.slot(depth - 2);
                    let s_fn = w.slot(depth - 1);
                    w.local_get(w.l_ctx);
                    w.local_get(s_obj);
                    w.local_get(s_fn);
                    w.call(FN_CHECK_BRAND);
                    w.if_(VOID);
                    w.emit_exception(pc_after, depth);
                    w.end();
                }
                OP_copy_data_properties => {
                    let mask = bc[pc + 1] as usize;
                    let s_target = w.slot(depth - 1 - (mask & 3));
                    let s_source = w.slot(depth - 1 - ((mask >> 2) & 7));
                    let s_excl = w.slot(depth - 1 - ((mask >> 5) & 7));
                    w.local_get(w.l_ctx);
                    w.local_get(s_target);
                    w.local_get(s_source);
                    w.local_get(s_excl);
                    w.call(FN_COPY_DATA_PROPS);
                    w.if_(VOID);
                    w.emit_exception(pc_after, depth);
                    w.end();
                }
                OP_catch => {
                    let tgt = branch_target(bc, pc, op).unwrap();
                    let catch_val = (5u64 << 32) | (tgt as u64);
                    w.i64_const(catch_val);
                    w.local_set(w.slot(depth));
                    depth += 1;
                }
                OP_nip_catch => {
                    let s_c = w.slot(depth - 2);
                    let s_v = w.slot(depth - 1);
                    w.local_get(s_c);
                    w.i64_const(32);
                    w.op(0x88);
                    w.op(0xa7);
                    w.i32_const(5);
                    w.op(0x47);
                    w.if_(VOID);
                    w.emit_deopt(pc, depth);
                    w.end();
                    w.local_get(s_v);
                    w.local_set(s_c);
                    depth -= 1;
                }
                OP_apply => {
                    let magic = read_u16(bc, pc + 1) as u32;
                    let s_fn = w.slot(depth - 3);
                    let s_this = w.slot(depth - 2);
                    let s_args = w.slot(depth - 1);
                    w.local_get(w.l_ctx);
                    w.local_get(w.l_sf);
                    w.u32_const(info.bc_buf as u32 + pc_after as u32);
                    w.local_get(s_fn);
                    w.local_get(s_this);
                    w.local_get(s_args);
                    w.u32_const(magic);
                    w.call(FN_APPLY);
                    w.local_set(w.l_v0);
                    w.emit_check_exc(w.l_v0, pc_after, depth - 3);
                    w.local_get(w.l_v0);
                    w.local_set(s_fn);
                    depth -= 2;
                }
                OP_typeof_is_undefined | OP_typeof_is_function => {
                    let s = w.slot(depth - 1);
                    w.local_get(w.l_ctx);
                    w.local_get(s);
                    w.i32_const(if op == OP_typeof_is_function { 1 } else { 0 });
                    w.call(FN_TYPEOF_IS);
                    w.emit_box_bool_from_top();
                    w.local_set(s);
                }
                OP_throw => {
                    let s = w.slot(depth - 1);
                    w.local_get(w.l_ctx);
                    w.local_get(s);
                    w.call(FN_THROW);
                    w.emit_exception(pc_after, depth - 1);
                    terminated = true;
                    break;
                }

                // Anything else: exact OSR deopt back to JS_CallInternal
                _ => {
                    w.emit_deopt(pc, depth);
                    terminated = true;
                    break;
                }
            }
            if op != OP_get_field2 {
                for h in &mut math_hints[clear_from..] {
                    *h = 0;
                }
            }
            pc = pc_after;
        }

        if !terminated && bb_idx + 1 >= n_bb {
            w.i64_const(JS_UNDEFINED);
            w.local_set(w.l_v0);
            w.emit_done(w.l_v0, 0);
        }

        if let Some(ref plan) = stackify {
            for &h in &plan.close_loops[bb_idx] {
                w.end();
                let popped = cf_stack.pop();
                debug_assert_eq!(popped.map(|x| x.0), Some(CfScope::Loop(h)));
            }
        }
    }

    if stackify.is_none() {
        w.end(); // end $dispatch loop (block_depth = 2)
    } else {
        debug_assert!(cf_stack.is_empty());
        debug_assert_eq!(w.block_depth, 2);
    }
    // Fallthrough if dispatch loop ever finishes without explicit return:
    w.i64_const(JS_UNDEFINED);
    w.local_set(w.l_v3);
    w.br(1); // -> $epilogue

    w.end(); // end $exc (block_depth = 1): l_t3 = pc_after_ptr, l_t2 = live stack depth
    if is_fast {
        for k in (0..w.max_exc_depth).rev() {
            let sk = w.slot(k);
            w.local_get(w.l_t2);
            w.u32_const(k as u32);
            w.op(0x4b); // i32.gt_u (depth > k)
            w.if_(VOID);
            if k >= 2 && for_of_depths.contains(&(k - 2)) {
                let s_iter = w.slot(k - 2);
                let s_next = w.slot(k - 1);
                w.local_get(sk);
                w.i64_const(JS_CATCH_OFFSET_0);
                w.op(0x51); // i64.eq
                w.if_(VOID);
                {
                    w.local_get(w.l_ctx);
                    w.local_get(w.l_sf);
                    w.local_get(w.l_t3);
                    w.local_get(s_iter);
                    w.local_get(s_next);
                    w.call(FN_EXC_CLOSE_ITER);
                    w.i64_const(JS_UNDEFINED);
                    w.local_set(s_iter);
                    w.i64_const(JS_UNDEFINED);
                    w.local_set(s_next);
                    w.i64_const(JS_UNDEFINED);
                    w.local_set(sk);
                }
                w.else_();
                {
                    w.emit_free_cold(sk);
                }
                w.end();
            } else {
                w.emit_free_cold(sk);
            }
            w.end();
        }
        w.local_get(w.l_sf);
        w.local_get(w.l_t3);
        w.i32_store(layout.off_sf_cur_pc);
        w.local_get(w.l_ctx);
        w.local_get(w.l_sf);
        w.call(FN_BUILD_BACKTRACE);
        w.i64_const(JS_EXCEPTION);
        w.local_set(w.l_v3);
        // fall through into $epilogue to free args, vars & pop sf!
    } else {
        for k in 0..w.max_exc_depth {
            w.local_get(w.l_t2);
            w.u32_const(k as u32);
            w.op(0x4b);
            w.if_(VOID);
            w.local_get(w.l_stack_buf);
            w.local_get(w.slot(k));
            w.i64_store((k * 8) as u32);
            w.end();
        }
        for &b in for_of_depths.iter().rev() {
            if b + 2 < w.max_exc_depth {
                w.local_get(w.l_t2);
                w.u32_const((b + 2) as u32);
                w.op(0x4b);
                w.if_(VOID);
                w.local_get(w.slot(b + 2));
                w.i64_const(JS_CATCH_OFFSET_0);
                w.op(0x51);
                w.local_get(w.slot(b + 1));
                w.i64_const(32);
                w.op(0x88);
                w.op(0xa7);
                w.u32_const(TAG_CATCH_OFFSET);
                w.op(0x46);
                w.op(0x71);
                w.if_(VOID);
                w.local_get(w.l_ctx);
                w.local_get(w.l_stack_buf);
                if b > 0 {
                    w.u32_const((b * 8) as u32);
                    w.op(0x6a);
                }
                w.call(FN_MATERIALIZE_ARRAY_ITER);
                w.op(0x1a);
                w.end();
                w.end();
            }
        }
        w.local_get(w.l_js);
        w.local_get(w.l_t3);
        w.i32_store(layout.off_js_out_pc);
        w.local_get(w.l_js);
        w.local_get(w.l_stack_buf);
        w.local_get(w.l_t2);
        w.i32_const(3);
        w.op(0x74); // l_t2 * 8
        w.op(0x6a);
        w.i32_store(layout.off_js_out_sp);
        w.i32_const(1);
        w.ret();
    }

    w.end(); // end $epilogue (block_depth = 0): l_v3 = ret_val (or JS_EXCEPTION)
    debug_assert_eq!(w.block_depth, 0);
    if is_fast {
        w.emit_fast_pop_frame();
        w.local_get(w.l_v3);
    } else {
        w.local_get(w.l_js);
        w.local_get(w.l_v3);
        w.i64_store(layout.off_js_out_val);
        w.local_get(w.l_js);
        w.local_get(w.l_stack_buf);
        w.i32_store(layout.off_js_out_sp);
        w.i32_const(0);
    }
    w.op(0x0b); // end function

    let mut fn_body = Vec::with_capacity(w.code.len() + 32);
    let i64_locals = 4 + info.stack_size + if is_fast { info.var_count } else { 0 };
    push_u32(&mut fn_body, 3);
    push_u32(&mut fn_body, 9);
    fn_body.push(I32);
    push_u32(&mut fn_body, i64_locals);
    fn_body.push(I64);
    push_u32(&mut fn_body, 2);
    fn_body.push(F64);
    fn_body.extend_from_slice(&w.code);
    fn_body
}

/// Tiny `f(ctx, js) -> i32` trampoline emitted when `g` exists: unlinks `js->sf` temporarily,
/// moves `arg_buf[0..arg_count]` into `g`, calls `g` directly, restores `sf`, and returns 0/1.
fn emit_f_trampoline(layout: JitLayout, info: JitFnInfo, g_fn_idx: u32) -> Vec<u8> {
    let mut c: Vec<u8> = Vec::with_capacity(128);
    // Params: 0 = ctx, 1 = js. Locals: 2 = sf (i32), 3 = rt (i32), 4 = arg_buf (i32), 5 = res (i64)
    push_u32(&mut c, 2);
    push_u32(&mut c, 3);
    c.push(I32);
    push_u32(&mut c, 1);
    c.push(I64);

    // sf = js->sf (local 2)
    c.push(0x20);
    push_u32(&mut c, 1);
    c.push(0x28);
    c.push(2);
    push_u32(&mut c, layout.off_js_sf);
    c.push(0x21);
    push_u32(&mut c, 2);
    // rt = ctx->rt (local 3)
    c.push(0x20);
    push_u32(&mut c, 0);
    c.push(0x28);
    c.push(2);
    push_u32(&mut c, layout.off_ctx_rt);
    c.push(0x21);
    push_u32(&mut c, 3);
    // rt->current_stack_frame = sf->prev_frame
    c.push(0x20);
    push_u32(&mut c, 3);
    c.push(0x20);
    push_u32(&mut c, 2);
    c.push(0x28);
    c.push(2);
    push_u32(&mut c, layout.off_sf_prev);
    c.push(0x36);
    c.push(2);
    push_u32(&mut c, layout.off_rt_cur_sf);
    // arg_buf = js->arg_buf (local 4)
    if info.arg_count > 0 {
        c.push(0x20);
        push_u32(&mut c, 1);
        c.push(0x28);
        c.push(2);
        push_u32(&mut c, layout.off_js_arg_buf);
        c.push(0x21);
        push_u32(&mut c, 4);
    }
    // Call g(ctx, js->func_obj, js->this_obj, a0..a{arg_count-1})
    c.push(0x20);
    push_u32(&mut c, 0);
    c.push(0x20);
    push_u32(&mut c, 1);
    c.push(0x29);
    c.push(2);
    push_u32(&mut c, layout.off_js_func_obj);
    c.push(0x20);
    push_u32(&mut c, 1);
    c.push(0x29);
    c.push(2);
    push_u32(&mut c, layout.off_js_this_obj);
    for k in 0..info.arg_count {
        // Load arg_buf[k], then clear arg_buf[k] = JS_UNDEFINED (transfer ownership to g)
        c.push(0x20);
        push_u32(&mut c, 4);
        c.push(0x29);
        c.push(2);
        push_u32(&mut c, k * 8);
        c.push(0x20);
        push_u32(&mut c, 4);
        c.push(0x42);
        push_i64(&mut c, JS_UNDEFINED as i64);
        c.push(0x37);
        c.push(2);
        push_u32(&mut c, k * 8);
    }
    c.push(0x10);
    push_u32(&mut c, g_fn_idx); // call g
    c.push(0x21);
    push_u32(&mut c, 5); // local.set res
                         // Restore rt->current_stack_frame = sf
    c.push(0x20);
    push_u32(&mut c, 3);
    c.push(0x20);
    push_u32(&mut c, 2);
    c.push(0x36);
    c.push(2);
    push_u32(&mut c, layout.off_rt_cur_sf);
    // if res == JS_EXCEPTION { return 1 }
    c.push(0x20);
    push_u32(&mut c, 5);
    c.push(0x42);
    push_i64(&mut c, JS_EXCEPTION as i64);
    c.push(0x51); // i64.eq
    c.push(0x04);
    c.push(VOID);
    c.push(0x41);
    push_i32(&mut c, 1);
    c.push(0x0f); // return
    c.push(0x0b); // end if
                  // js->out_val = res; return 0
    c.push(0x20);
    push_u32(&mut c, 1);
    c.push(0x20);
    push_u32(&mut c, 5);
    c.push(0x37);
    c.push(2);
    push_u32(&mut c, layout.off_js_out_val);
    c.push(0x41);
    push_i32(&mut c, 0);
    c.push(0x0b); // end fn
    c
}

const MAX_COMBINED_FNS: usize = 512;
const MAX_COMBINED_BYTES: usize = 2 * 1024 * 1024;

// Minimal zero-import Wasm 1.0 stub modules used solely to reserve 1 or 2 table slots via the
// existing `jit_compile` host import during a multi-function batch flush. Immediately overwritten
// by the combined module's active Element Section (9) before returning to JS.
const STUB_WASM_1: &[u8] = &[
    0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, // magic + v1
    0x01, 0x04, 0x01, 0x60, 0x00, 0x00, // Type: 1: () -> ()
    0x03, 0x02, 0x01, 0x00, // Func: 1: type 0
    0x07, 0x05, 0x01, 0x01, b'f', 0x00, 0x00, // Export: "f" -> func 0
    0x0a, 0x05, 0x01, 0x03, 0x00, 0x00, 0x0b, // Code: unreachable
];
const STUB_WASM_2: &[u8] = &[
    0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, // magic + v1
    0x01, 0x04, 0x01, 0x60, 0x00, 0x00, // Type: 1: () -> ()
    0x03, 0x03, 0x02, 0x00, 0x00, // Func: 2: type 0, type 0
    0x07, 0x09, 0x02, 0x01, b'f', 0x00, 0x00, 0x01, b'g', 0x00, 0x01, // Exports: "f", "g"
    0x0a, 0x09, 0x02, 0x03, 0x00, 0x00, 0x0b, 0x03, 0x00, 0x00, 0x0b, // Code: 2x unreachable
];

struct CompiledMeta {
    ctx: *mut std::ffi::c_void,
    b: *mut std::ffi::c_void,
    layout: JitLayout,
    info: JitFnInfo,
    depth_at: Vec<i32>,
    is_target: Vec<bool>,
    bb_starts: Vec<usize>,
    pc_to_bb: Vec<i32>,
    ic_pcs: Vec<usize>,
    ic_base: u32,
    for_of_depths: Vec<usize>,
    obj_templates: ObjTemplates,
    call_pcs: Vec<(usize, u32)>, // sorted (pc, argc) for eligible argc <= 4 non-tail calls
    call_ics: Box<[u32]>,        // stable guest memory: 0=unseen, >0=observed callee g_slot
    specialized_slots: Vec<u32>, // 0=unspecialized, >0=specialized callee g_slot
}

struct CompiledEntry {
    f_slot: u32,
    f_idx: u32,
    f_body: Vec<u8>,
    g_sig: Option<u32>,
    g_body: Option<Vec<u8>>,
    meta: CompiledMeta,
}

struct CombinedState {
    entries: Vec<CompiledEntry>,
    queued: Vec<(*mut std::ffi::c_void, *mut std::ffi::c_void)>,
    first_queued_tick: u32,
    next_fn_idx: u32,
    body_bytes: usize,
    last_wasm_bytes: usize,
    cur_tick: u32,
    last_compile_tick: u32,
    needs_respecialize: bool,
    total_specialized_sites: usize,
    total_rebuilds: usize,
}

impl CombinedState {
    const fn new() -> Self {
        Self {
            entries: Vec::new(),
            queued: Vec::new(),
            first_queued_tick: 0,
            next_fn_idx: NUM_IMPORTS + 1, // right after FN_FREE_RC
            body_bytes: 0,
            last_wasm_bytes: 0,
            cur_tick: 0,
            last_compile_tick: 0,
            needs_respecialize: false,
            total_specialized_sites: 0,
            total_rebuilds: 0,
        }
    }
}

thread_local! {
    static COMBINED: RefCell<CombinedState> = const { RefCell::new(CombinedState::new()) };
}

struct PreparedEntry {
    b: *mut std::ffi::c_void,
    f_idx: u32,
    f_body: Vec<u8>,
    g_sig: Option<u32>,
    g_body: Option<Vec<u8>>,
    f_frame_bytes: u32,
    meta: CompiledMeta,
}

struct ExtraFn<'a> {
    f_body: &'a [u8],
    g: Option<(u32, &'a [u8])>,
    f_idx: u32,
}

/// Assemble a Wasm 1.0 module containing `[FN_FREE_RC, prev_entries..., batch_prefix..., extra?]`.
/// Active Element Section (9) segments overwrite every `prev_entry` and `batch_prefix` table slot
/// in place. When `extra` is `Some(...)`, exports `"f"` (and optional `"g"`) for that final entry;
/// when `None` (in-place re-specialization), exports `"f"` for `prev_entries[0]`.
fn assemble_combined_wasm(
    prev_entries: &[CompiledEntry],
    batch_prefix: &[(&PreparedEntry, u32)], // (entry, reserved_f_slot)
    extra: Option<ExtraFn<'_>>,
) -> Vec<u8> {
    let free_rc_body = emit_free_rc_body();
    let prev_fn_count: u32 = prev_entries
        .iter()
        .map(|e| if e.g_body.is_some() { 2 } else { 1 })
        .sum();
    let batch_fn_count: u32 = batch_prefix
        .iter()
        .map(|(e, _)| if e.g_body.is_some() { 2 } else { 1 })
        .sum();
    let extra_fn_count: u32 = match &extra {
        Some(ex) if ex.g.is_some() => 2,
        Some(_) => 1,
        None => 0,
    };
    let total_defined_fns: u32 = 1 + prev_fn_count + batch_fn_count + extra_fn_count;
    let prev_bytes: usize = prev_entries
        .iter()
        .map(|e| e.f_body.len() + e.g_body.as_ref().map_or(0, Vec::len))
        .sum();
    let batch_bytes: usize = batch_prefix
        .iter()
        .map(|(e, _)| e.f_body.len() + e.g_body.as_ref().map_or(0, Vec::len))
        .sum();
    let extra_bytes: usize = match &extra {
        Some(ex) => ex.f_body.len() + ex.g.map_or(0, |(_, b)| b.len()),
        None => 0,
    };

    let elem_seg_count = prev_entries.len() + batch_prefix.len();
    let mut wasm = Vec::with_capacity(
        prev_bytes + batch_bytes + extra_bytes + free_rc_body.len() + elem_seg_count * 24 + 1024,
    );
    wasm.extend_from_slice(&[0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00]);

    // Type section (1)
    let mut sec = Vec::new();
    push_u32(&mut sec, SIGS.len() as u32);
    for (params, results) in SIGS {
        sec.push(0x60);
        push_u32(&mut sec, params.len() as u32);
        sec.extend_from_slice(params);
        push_u32(&mut sec, results.len() as u32);
        sec.extend_from_slice(results);
    }
    push_section(&mut wasm, 1, &sec);

    // Import section (2): memory + table + NUM_IMPORTS helper functions
    sec.clear();
    push_u32(&mut sec, 2 + NUM_IMPORTS);
    push_str(&mut sec, "e");
    push_str(&mut sec, "memory");
    sec.push(0x02);
    sec.push(0x00);
    push_u32(&mut sec, 1);
    push_str(&mut sec, "e");
    push_str(&mut sec, "table");
    sec.push(0x01); // table
    sec.push(0x70); // funcref
    sec.push(0x00); // min only (growable)
    push_u32(&mut sec, 1);
    for &(name, sig_idx) in IMPORTS {
        push_str(&mut sec, "e");
        push_str(&mut sec, name);
        sec.push(0x00);
        push_u32(&mut sec, sig_idx);
    }
    push_section(&mut wasm, 2, &sec);

    // Function section (3)
    sec.clear();
    push_u32(&mut sec, total_defined_fns);
    push_u32(&mut sec, 1); // FN_FREE_RC: (i32, i64) -> ()
    for e in prev_entries {
        push_u32(&mut sec, 0);
        if let Some(gs) = e.g_sig {
            push_u32(&mut sec, gs);
        }
    }
    for (e, _) in batch_prefix {
        push_u32(&mut sec, 0);
        if let Some(gs) = e.g_sig {
            push_u32(&mut sec, gs);
        }
    }
    if let Some(ex) = &extra {
        push_u32(&mut sec, 0);
        if let Some((gs, _)) = ex.g {
            push_u32(&mut sec, gs);
        }
    }
    push_section(&mut wasm, 3, &sec);

    // Export section (7)
    sec.clear();
    match &extra {
        Some(ex) if ex.g.is_some() => {
            push_u32(&mut sec, 2);
            push_str(&mut sec, "f");
            sec.push(0x00);
            push_u32(&mut sec, ex.f_idx);
            push_str(&mut sec, "g");
            sec.push(0x00);
            push_u32(&mut sec, ex.f_idx + 1);
        }
        Some(ex) => {
            push_u32(&mut sec, 1);
            push_str(&mut sec, "f");
            sec.push(0x00);
            push_u32(&mut sec, ex.f_idx);
        }
        None => {
            // Re-specialization rebuild: export entry 0's `f` so host `jit_compile` succeeds
            // while Element Section (9) updates all existing table slots in place.
            push_u32(&mut sec, 1);
            push_str(&mut sec, "f");
            sec.push(0x00);
            push_u32(&mut sec, prev_entries[0].f_idx);
        }
    }
    push_section(&mut wasm, 7, &sec);

    // Element section (9): re-bind all previous combined table slots + reserved batch slots
    if elem_seg_count > 0 {
        sec.clear();
        push_u32(&mut sec, elem_seg_count as u32);
        for e in prev_entries {
            sec.push(0x00); // active segment for table 0
            sec.push(0x41); // i32.const
            push_i32(&mut sec, e.f_slot as i32);
            sec.push(0x0b); // end offset expr
            if e.g_body.is_some() {
                push_u32(&mut sec, 2);
                push_u32(&mut sec, e.f_idx);
                push_u32(&mut sec, e.f_idx + 1);
            } else {
                push_u32(&mut sec, 1);
                push_u32(&mut sec, e.f_idx);
            }
        }
        for &(e, f_slot) in batch_prefix {
            sec.push(0x00);
            sec.push(0x41);
            push_i32(&mut sec, f_slot as i32);
            sec.push(0x0b);
            if e.g_body.is_some() {
                push_u32(&mut sec, 2);
                push_u32(&mut sec, e.f_idx);
                push_u32(&mut sec, e.f_idx + 1);
            } else {
                push_u32(&mut sec, 1);
                push_u32(&mut sec, e.f_idx);
            }
        }
        push_section(&mut wasm, 9, &sec);
    }

    // Code section (10)
    sec.clear();
    push_u32(&mut sec, total_defined_fns);
    push_u32(&mut sec, free_rc_body.len() as u32);
    sec.extend_from_slice(&free_rc_body);
    for e in prev_entries {
        push_u32(&mut sec, e.f_body.len() as u32);
        sec.extend_from_slice(&e.f_body);
        if let Some(ref gb) = e.g_body {
            push_u32(&mut sec, gb.len() as u32);
            sec.extend_from_slice(gb);
        }
    }
    for (e, _) in batch_prefix {
        push_u32(&mut sec, e.f_body.len() as u32);
        sec.extend_from_slice(&e.f_body);
        if let Some(ref gb) = e.g_body {
            push_u32(&mut sec, gb.len() as u32);
            sec.extend_from_slice(gb);
        }
    }
    if let Some(ex) = &extra {
        push_u32(&mut sec, ex.f_body.len() as u32);
        sec.extend_from_slice(ex.f_body);
        if let Some((_, gb_bytes)) = ex.g {
            push_u32(&mut sec, gb_bytes.len() as u32);
            sec.extend_from_slice(gb_bytes);
        }
    }
    push_section(&mut wasm, 10, &sec);
    wasm
}

/// Re-emit any live combined entries whose call-site ICs observed new compiled callees in
/// `state.entries`, upgrading those sites from `call_indirect` to guarded direct Wasm `call`
/// (enabling V8 TurboFan inlining across the combined module). Returns `true` if any entry changed.
fn try_specialize_entries(state: &mut CombinedState) -> bool {
    if state.entries.is_empty() {
        return false;
    }
    // Map callee fast table slot (`f_slot + 1`) -> `(internal g_idx, g_sig)`
    let mut g_slot_map: HashMap<u32, (u32, u32)> = HashMap::with_capacity(state.entries.len());
    for e in &state.entries {
        if let Some(gs) = e.g_sig {
            g_slot_map.insert(e.f_slot + 1, (e.f_idx + 1, gs));
        }
    }
    if g_slot_map.is_empty() {
        return false;
    }

    let mut any_changed = false;
    for e in &mut state.entries {
        if e.meta.b.is_null() || e.meta.call_pcs.is_empty() {
            continue;
        }
        let mut entry_changed = false;
        let mut new_spec_count = 0usize;
        for (k, &(_, argc)) in e.meta.call_pcs.iter().enumerate() {
            let obs = e.meta.call_ics[k];
            if obs > 0 && obs != e.meta.specialized_slots[k] {
                if let Some(&(_, gs)) = g_slot_map.get(&obs) {
                    if gs == SIG_FAST_BASE + argc {
                        if e.meta.specialized_slots[k] == 0 {
                            new_spec_count += 1;
                        }
                        e.meta.specialized_slots[k] = obs;
                        entry_changed = true;
                    }
                }
            }
        }
        if !entry_changed {
            continue;
        }

        let ic_base_addr = e.meta.call_ics.as_ptr() as u32;
        let call_sites: Vec<CallSiteSpec> = e
            .meta
            .call_pcs
            .iter()
            .enumerate()
            .map(|(k, &(pc, _))| {
                let slot = e.meta.specialized_slots[k];
                if slot > 0 {
                    let &(g_idx, _) = &g_slot_map[&slot];
                    CallSiteSpec {
                        pc,
                        ic_addr: 0,
                        direct: Some((slot, g_idx)),
                    }
                } else {
                    CallSiteSpec {
                        pc,
                        ic_addr: ic_base_addr + (k as u32) * 4,
                        direct: None,
                    }
                }
            })
            .collect();

        let bc =
            unsafe { std::slice::from_raw_parts(e.meta.info.bc_buf, e.meta.info.bc_len as usize) };
        let is_fast = e.g_body.is_some();
        let new_body = emit_fn_body(
            e.meta.ctx,
            e.meta.b,
            e.meta.layout,
            e.meta.info,
            bc,
            &e.meta.depth_at,
            &e.meta.is_target,
            &e.meta.bb_starts,
            &e.meta.pc_to_bb,
            &e.meta.ic_pcs,
            e.meta.ic_base,
            &e.meta.for_of_depths,
            &e.meta.obj_templates,
            &call_sites,
            is_fast,
        );
        if is_fast {
            let old_len = e.g_body.as_ref().map_or(0, Vec::len);
            state.body_bytes = state.body_bytes - old_len + new_body.len();
            e.g_body = Some(new_body);
        } else {
            let old_len = e.f_body.len();
            state.body_bytes = state.body_bytes - old_len + new_body.len();
            e.f_body = new_body;
        }
        state.total_specialized_sites += new_spec_count;
        any_changed = true;
    }
    any_changed
}

fn flush_queued_batch(queue: Vec<(*mut std::ffi::c_void, *mut std::ffi::c_void)>) {
    if queue.is_empty() {
        return;
    }
    let mut layout = JitLayout::default();
    unsafe { qjs_jit_layout(&mut layout) };

    // Upgrade any existing callers first so we don't need an extra rebuild later.
    let (mut next_idx, mut count, mut bytes) = COMBINED.with(|c| {
        let mut c = c.borrow_mut();
        try_specialize_entries(&mut c);
        (c.next_fn_idx, c.entries.len(), c.body_bytes)
    });

    let mut combined_batch: Vec<PreparedEntry> = Vec::with_capacity(queue.len());
    let mut standalone_batch: Vec<PreparedEntry> = Vec::new();

    for (ctx, b) in queue {
        let mut info = JitFnInfo::default();
        unsafe { qjs_jit_fn_info(b, &mut info) };
        let use_combined = count < MAX_COMBINED_FNS && bytes < MAX_COMBINED_BYTES;
        let assigned_f_idx = if use_combined {
            next_idx
        } else {
            NUM_IMPORTS + 1
        };
        let Some(prep) = compile_entry_bodies(ctx, b, layout, info, assigned_f_idx, use_combined)
        else {
            unsafe { qjs_jit_finish_queued(b, -1, 0, 0) };
            continue;
        };
        if use_combined {
            next_idx += if prep.g_body.is_some() { 2 } else { 1 };
            count += 1;
            bytes += prep.f_body.len() + prep.g_body.as_ref().map_or(0, Vec::len);
            combined_batch.push(prep);
        } else {
            standalone_batch.push(prep);
        }
    }

    // Install the entire combined batch in ONE combined-module build!
    if !combined_batch.is_empty() {
        let n = combined_batch.len();
        let mut reserved_slots: Vec<u32> = Vec::with_capacity(n.saturating_sub(1));
        let mut reserve_ok = true;
        for prep in &combined_batch[..n - 1] {
            let stub = if prep.g_body.is_some() {
                STUB_WASM_2
            } else {
                STUB_WASM_1
            };
            let slot = unsafe { jit_compile(stub.as_ptr(), stub.len()) };
            if slot <= 0 {
                reserve_ok = false;
                break;
            }
            reserved_slots.push(slot as u32);
        }
        if !reserve_ok {
            for prep in &combined_batch {
                unsafe { qjs_jit_finish_queued(prep.b, -1, 0, 0) };
            }
        } else {
            let last = &combined_batch[n - 1];
            let wasm = COMBINED.with(|c| {
                let c = c.borrow();
                let prefix: Vec<(&PreparedEntry, u32)> = combined_batch[..n - 1]
                    .iter()
                    .zip(reserved_slots.iter().copied())
                    .collect();
                let ex = ExtraFn {
                    f_body: &last.f_body,
                    g: last.g_body.as_deref().map(|gb| (last.g_sig.unwrap(), gb)),
                    f_idx: last.f_idx,
                };
                assemble_combined_wasm(&c.entries, &prefix, Some(ex))
            });
            let wasm_len = wasm.len();
            let last_slot = unsafe { jit_compile(wasm.as_ptr(), wasm_len) };
            if last_slot > 0 {
                reserved_slots.push(last_slot as u32);
                let mut finish_list: Vec<(*mut std::ffi::c_void, i32, i32, u32)> =
                    Vec::with_capacity(n);
                COMBINED.with(|c| {
                    let mut c = c.borrow_mut();
                    for (prep, slot) in combined_batch.into_iter().zip(reserved_slots) {
                        let has_fast = prep.g_body.is_some();
                        let added_bytes =
                            prep.f_body.len() + prep.g_body.as_ref().map_or(0, Vec::len);
                        let added_fns = if has_fast { 2 } else { 1 };
                        finish_list.push((
                            prep.b,
                            slot as i32,
                            if has_fast { (slot + 1) as i32 } else { 0 },
                            prep.f_frame_bytes,
                        ));
                        c.entries.push(CompiledEntry {
                            f_slot: slot,
                            f_idx: prep.f_idx,
                            f_body: prep.f_body,
                            g_sig: prep.g_sig,
                            g_body: prep.g_body,
                            meta: prep.meta,
                        });
                        c.next_fn_idx += added_fns;
                        c.body_bytes += added_bytes;
                    }
                    c.last_wasm_bytes = wasm_len;
                    c.last_compile_tick = c.cur_tick;
                    c.needs_respecialize = true;
                    c.total_rebuilds += 1;
                });
                for (b, f_slot, fast_slot, frame_bytes) in finish_list {
                    unsafe { qjs_jit_finish_queued(b, f_slot, fast_slot, frame_bytes) };
                }
            } else {
                for prep in &combined_batch {
                    unsafe { qjs_jit_finish_queued(prep.b, -1, 0, 0) };
                }
            }
        }
    }

    // Spillover standalone entries past MAX_COMBINED_FNS / MAX_COMBINED_BYTES
    for prep in standalone_batch {
        let ex = ExtraFn {
            f_body: &prep.f_body,
            g: prep.g_body.as_deref().map(|gb| (prep.g_sig.unwrap(), gb)),
            f_idx: prep.f_idx,
        };
        let wasm = assemble_combined_wasm(&[], &[], Some(ex));
        let idx = unsafe { jit_compile(wasm.as_ptr(), wasm.len()) };
        if idx > 0 {
            let fast_slot = if prep.g_body.is_some() { idx + 1 } else { 0 };
            unsafe { qjs_jit_finish_queued(prep.b, idx, fast_slot, prep.f_frame_bytes) };
        } else {
            unsafe { qjs_jit_finish_queued(prep.b, -1, 0, 0) };
        }
    }
}

thread_local! {
    // whether the update that is running has had its batch tick at its wait for the engine
    static WAITED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// An update begins: the counts that find a hot function go by it. The batch tick that
/// follows an update is taken where that update waits for the engine (`on_engine_wait`);
/// it is taken here for the first update and after an update that never waited.
pub(crate) fn on_tick() {
    unsafe { qjs_jit_on_tick() };
    if !WAITED.replace(false) {
        batch_tick();
    }
}

/// The guest is about to wait for the engine's answer to an update's messages, with nothing
/// of the scene to run until it comes: what is queued is compiled in that wait, where the
/// next update's start would have compiled it in the scene's own time. Once an update, and
/// not before the first.
pub(crate) fn on_engine_wait() {
    if COMBINED.with(|c| c.borrow().cur_tick) == 0 {
        return;
    }
    if !WAITED.replace(true) {
        batch_tick();
    }
}

fn batch_tick() {
    enum TickAction {
        None,
        FlushBatch(Vec<(*mut std::ffi::c_void, *mut std::ffi::c_void)>),
        Respecialize(Vec<u8>),
    }
    let action = COMBINED.with(|c| {
        let mut c = c.borrow_mut();
        c.cur_tick = c.cur_tick.wrapping_add(1);
        if !c.queued.is_empty() {
            let wait = if c.entries.is_empty() {
                1
            } else if c.entries.len() < 32 {
                4
            } else {
                15
            };
            if c.queued.len() >= 64 || c.cur_tick.wrapping_sub(c.first_queued_tick) >= wait {
                return TickAction::FlushBatch(std::mem::take(&mut c.queued));
            }
            return TickAction::None;
        }
        if c.needs_respecialize && c.cur_tick.wrapping_sub(c.last_compile_tick) >= 2 {
            c.needs_respecialize = false;
            if try_specialize_entries(&mut c) && !c.entries.is_empty() {
                return TickAction::Respecialize(assemble_combined_wasm(&c.entries, &[], None));
            }
        }
        TickAction::None
    });
    match action {
        TickAction::None => {}
        TickAction::FlushBatch(batch) => flush_queued_batch(batch),
        TickAction::Respecialize(wasm) => {
            let wasm_len = wasm.len();
            let idx = unsafe { jit_compile(wasm.as_ptr(), wasm_len) };
            if idx > 0 {
                COMBINED.with(|c| {
                    let mut c = c.borrow_mut();
                    c.last_wasm_bytes = wasm_len;
                    c.total_rebuilds += 1;
                });
            }
        }
    }
}

#[no_mangle]
pub extern "C" fn dcl_jit_on_free_bytecode(b: *mut std::ffi::c_void) {
    COMBINED.with(|c| {
        if let Ok(mut c) = c.try_borrow_mut() {
            c.queued.retain(|&(_, qb)| qb != b);
            for e in &mut c.entries {
                if e.meta.b == b {
                    e.meta.b = std::ptr::null_mut();
                }
            }
        }
    });
}

fn compile_entry_bodies(
    ctx: *mut std::ffi::c_void,
    b: *mut std::ffi::c_void,
    layout: JitLayout,
    info: JitFnInfo,
    new_f_idx: u32,
    use_combined: bool,
) -> Option<PreparedEntry> {
    if info.func_kind != 0 || info.bc_len == 0 || info.bc_len > 65536 || info.stack_size > 256 {
        return None;
    }
    let bc = unsafe { std::slice::from_raw_parts(info.bc_buf, info.bc_len as usize) };
    let len = bc.len();

    let mut depth_at: Vec<i32> = vec![-1; len];
    let mut is_target: Vec<bool> = vec![false; len];
    let mut worklist: Vec<(usize, usize)> = vec![(0, 0)];
    is_target[0] = true;

    let mut ic_pcs: Vec<usize> = Vec::new();
    let mut call_pcs: Vec<(usize, u32)> = Vec::new();
    let mut for_of_depth_set: BTreeSet<usize> = BTreeSet::new();
    let mut visited = vec![false; len];
    let mut has_loop = false;
    let mut total_ops: u32 = 0;
    let mut slow_ops: u32 = 0;
    let mut can_fast = info.var_ref_count == 0
        && info.arg_count <= 4
        && info.var_count <= 48
        && info.stack_size <= 64;

    while let Some((mut pc, mut depth)) = worklist.pop() {
        while pc < len {
            if depth_at[pc] != -1 {
                if depth_at[pc] != depth as i32 {
                    return None;
                }
                break;
            }
            depth_at[pc] = depth as i32;
            let op = bc[pc];
            if (op as usize) >= OP_COUNT || refused_op(op) {
                return None;
            }
            let sz = OP_INFO[op as usize].size as usize;
            if pc + sz > len {
                return None;
            }
            if !visited[pc] {
                visited[pc] = true;
                total_ops += 1;
                if matches!(op, OP_get_field | OP_get_field2 | OP_put_field) {
                    ic_pcs.push(pc);
                }
                match op {
                    OP_call0..=OP_call3 => {
                        call_pcs.push((pc, (op - OP_call0) as u32));
                    }
                    OP_call | OP_call_method => {
                        let argc = read_u16(bc, pc + 1) as u32;
                        if argc <= 4 {
                            call_pcs.push((pc, argc));
                        }
                    }
                    _ => {}
                }
                if op == OP_for_of_start && depth >= 1 {
                    for_of_depth_set.insert(depth - 1);
                }
                let fast_ok = op_allowed_in_fast(bc, pc, op);
                if can_fast && !fast_ok {
                    can_fast = false;
                }
                if !fast_ok
                    || matches!(
                        op,
                        OP_fclosure
                            | OP_fclosure8
                            | OP_get_var
                            | OP_get_var_undef
                            | OP_put_var
                            | OP_put_var_init
                            | OP_array_from
                            | OP_call_constructor
                            | OP_for_in_start
                            | OP_for_in_next
                            | OP_delete
                            | OP_in
                            | OP_instanceof
                            | OP_typeof
                            | OP_to_object
                    )
                {
                    slow_ops += 1;
                }
            }

            let (pop, push) = stack_effect(bc, pc, op);
            if depth < pop {
                return None;
            }
            let next_depth = depth - pop + push;
            if next_depth > info.stack_size as usize {
                return None;
            }

            if is_uncond_jump(op) {
                let tgt = branch_target(bc, pc, op)?;
                if tgt >= len {
                    return None;
                }
                if tgt <= pc {
                    has_loop = true;
                }
                is_target[tgt] = true;
                worklist.push((tgt, next_depth));
                break;
            } else if is_cond_jump(op) {
                let tgt = branch_target(bc, pc, op)?;
                if tgt >= len {
                    return None;
                }
                if tgt <= pc {
                    has_loop = true;
                }
                is_target[tgt] = true;
                worklist.push((tgt, next_depth));
                pc += sz;
                depth = next_depth;
            } else if is_term_op(op) {
                break;
            } else {
                pc += sz;
                depth = next_depth;
            }
        }
    }

    // Selectivity gate: skip functions unlikely to pay back their Wasm footprint & tiering cost.
    // - Non-fast functions run through JS_CallInternal + JitState; only worth compiling with a loop.
    // - Loopless fast functions called from compiled code (`from_jit != 0`) are allowed down to 2
    //   ops so hot helpers (e.g. vector math / getters) can be inlined into their callers.
    let min_ops = if info.from_jit != 0 { 2 } else { 5 };
    if !has_loop && (!can_fast || total_ops < min_ops || slow_ops * 3 > total_ops) {
        return None;
    }

    let mut bb_set = BTreeSet::new();
    for pc in 0..len {
        if is_target[pc] && depth_at[pc] >= 0 {
            bb_set.insert(pc);
        }
    }
    for pc in 0..len {
        if depth_at[pc] >= 0 {
            let op = bc[pc];
            if is_cond_jump(op) {
                let next = pc + OP_INFO[op as usize].size as usize;
                if next < len && depth_at[next] >= 0 {
                    bb_set.insert(next);
                }
            }
        }
    }
    let bb_starts: Vec<usize> = bb_set.into_iter().collect();
    if bb_starts.is_empty() || bb_starts.len() > 2048 {
        return None;
    }
    let mut pc_to_bb: Vec<i32> = vec![-1; len];
    for (idx, &start_pc) in bb_starts.iter().enumerate() {
        pc_to_bb[start_pc] = idx as i32;
    }

    ic_pcs.sort_unstable();
    call_pcs.sort_unstable_by_key(|&(pc, _)| pc);
    let ic_base = if !ic_pcs.is_empty() {
        let ptr = unsafe { qjs_jit_alloc_ics(ctx, b, ic_pcs.len() as u32) };
        if ptr.is_null() {
            return None;
        }
        ptr as u32
    } else {
        0
    };

    let obj_templates = plan_object_templates(ctx, b, bc, &depth_at);
    let for_of_depths: Vec<usize> = for_of_depth_set.into_iter().collect();
    let new_g_sig = can_fast.then_some(SIG_FAST_BASE + info.arg_count);

    let call_ics: Box<[u32]> = if use_combined {
        vec![0u32; call_pcs.len()].into_boxed_slice()
    } else {
        Box::new([])
    };
    let specialized_slots = vec![0u32; call_pcs.len()];
    let call_ic_base = call_ics.as_ptr() as u32;
    let call_sites: Vec<CallSiteSpec> = if use_combined {
        call_pcs
            .iter()
            .enumerate()
            .map(|(k, &(pc, _))| CallSiteSpec {
                pc,
                ic_addr: call_ic_base + (k as u32) * 4,
                direct: None,
            })
            .collect()
    } else {
        Vec::new()
    };

    let (f_body, g_body) = if can_fast {
        let gb = emit_fn_body(
            ctx,
            b,
            layout,
            info,
            bc,
            &depth_at,
            &is_target,
            &bb_starts,
            &pc_to_bb,
            &ic_pcs,
            ic_base,
            &for_of_depths,
            &obj_templates,
            &call_sites,
            true,
        );
        let fb = emit_f_trampoline(layout, info, new_f_idx + 1);
        (fb, Some(gb))
    } else {
        let fb = emit_fn_body(
            ctx,
            b,
            layout,
            info,
            bc,
            &depth_at,
            &is_target,
            &bb_starts,
            &pc_to_bb,
            &ic_pcs,
            ic_base,
            &for_of_depths,
            &obj_templates,
            &call_sites,
            false,
        );
        (fb, None)
    };

    let f_frame_bytes = if can_fast {
        176 + 9 * 6
    } else {
        176 + 9 * (17 + info.stack_size)
    };
    Some(PreparedEntry {
        b,
        f_idx: new_f_idx,
        f_body,
        g_sig: new_g_sig,
        g_body,
        f_frame_bytes,
        meta: CompiledMeta {
            ctx,
            b,
            layout,
            info,
            depth_at,
            is_target,
            bb_starts,
            pc_to_bb,
            ic_pcs,
            ic_base,
            for_of_depths,
            obj_templates,
            call_pcs,
            call_ics,
            specialized_slots,
        },
    })
}

#[no_mangle]
pub extern "C" fn dcl_jit_compile_fn(ctx: *mut std::ffi::c_void, b: *mut std::ffi::c_void) -> i32 {
    // During onUpdate ticks (cur_tick > 0), queue for batched combined-module compilation in
    // `batch_tick()` so many newly hot functions compile together in one module build instead of
    // rebuilding the entire combined module per function.
    let queued = COMBINED.with(|c| {
        let mut c = c.borrow_mut();
        if c.cur_tick > 0 {
            if c.queued.is_empty() {
                c.first_queued_tick = c.cur_tick;
            }
            c.queued.push((ctx, b));
            return true;
        }
        false
    });
    if queued {
        return 0;
    }

    // Immediate path (cur_tick == 0, e.g. onStart / explicit low-threshold tests)
    let mut layout = JitLayout::default();
    let mut info = JitFnInfo::default();
    unsafe {
        qjs_jit_layout(&mut layout);
        qjs_jit_fn_info(b, &mut info);
    }
    let (use_combined, new_f_idx) = COMBINED.with(|c| {
        let c = c.borrow();
        let ok = c.entries.len() < MAX_COMBINED_FNS && c.body_bytes < MAX_COMBINED_BYTES;
        (ok, if ok { c.next_fn_idx } else { NUM_IMPORTS + 1 })
    });
    let Some(prep) = compile_entry_bodies(ctx, b, layout, info, new_f_idx, use_combined) else {
        return -1;
    };
    let wasm = COMBINED.with(|c| {
        let mut c = c.borrow_mut();
        let ex = ExtraFn {
            f_body: &prep.f_body,
            g: prep.g_body.as_deref().map(|gb| (prep.g_sig.unwrap(), gb)),
            f_idx: prep.f_idx,
        };
        if use_combined {
            try_specialize_entries(&mut c);
            assemble_combined_wasm(&c.entries, &[], Some(ex))
        } else {
            assemble_combined_wasm(&[], &[], Some(ex))
        }
    });
    let wasm_len = wasm.len();
    let idx = unsafe { jit_compile(wasm.as_ptr(), wasm_len) };
    if idx > 0 {
        unsafe { qjs_jit_set_frame_bytes(b, prep.f_frame_bytes) };
        let has_fast = prep.g_body.is_some();
        if has_fast {
            unsafe { qjs_jit_set_fast_fn(b, idx + 1) };
        }
        if use_combined {
            COMBINED.with(|c| {
                let mut c = c.borrow_mut();
                let added_bytes = prep.f_body.len() + prep.g_body.as_ref().map_or(0, Vec::len);
                let added_fns = if has_fast { 2 } else { 1 };
                c.entries.push(CompiledEntry {
                    f_slot: idx as u32,
                    f_idx: prep.f_idx,
                    f_body: prep.f_body,
                    g_sig: prep.g_sig,
                    g_body: prep.g_body,
                    meta: prep.meta,
                });
                c.next_fn_idx += added_fns;
                c.body_bytes += added_bytes;
                c.last_wasm_bytes = wasm_len;
                c.last_compile_tick = c.cur_tick;
                c.needs_respecialize = true;
                c.total_rebuilds += 1;
            });
        }
    }
    idx
}
