// Auto-generated from patched-rquickjs-sys/quickjs/quickjs-opcode.h
#![allow(dead_code, non_upper_case_globals)]

pub const OP_invalid: u8 = 0;
pub const OP_push_i32: u8 = 1;
pub const OP_push_const: u8 = 2;
pub const OP_fclosure: u8 = 3;
pub const OP_push_atom_value: u8 = 4;
pub const OP_private_symbol: u8 = 5;
pub const OP_undefined: u8 = 6;
pub const OP_null: u8 = 7;
pub const OP_push_this: u8 = 8;
pub const OP_push_false: u8 = 9;
pub const OP_push_true: u8 = 10;
pub const OP_object: u8 = 11;
pub const OP_special_object: u8 = 12;
pub const OP_rest: u8 = 13;
pub const OP_drop: u8 = 14;
pub const OP_nip: u8 = 15;
pub const OP_nip1: u8 = 16;
pub const OP_dup: u8 = 17;
pub const OP_dup1: u8 = 18;
pub const OP_dup2: u8 = 19;
pub const OP_dup3: u8 = 20;
pub const OP_insert2: u8 = 21;
pub const OP_insert3: u8 = 22;
pub const OP_insert4: u8 = 23;
pub const OP_perm3: u8 = 24;
pub const OP_perm4: u8 = 25;
pub const OP_perm5: u8 = 26;
pub const OP_swap: u8 = 27;
pub const OP_swap2: u8 = 28;
pub const OP_rot3l: u8 = 29;
pub const OP_rot3r: u8 = 30;
pub const OP_rot4l: u8 = 31;
pub const OP_rot5l: u8 = 32;
pub const OP_call_constructor: u8 = 33;
pub const OP_call: u8 = 34;
pub const OP_tail_call: u8 = 35;
pub const OP_call_method: u8 = 36;
pub const OP_tail_call_method: u8 = 37;
pub const OP_array_from: u8 = 38;
pub const OP_apply: u8 = 39;
pub const OP_return: u8 = 40;
pub const OP_return_undef: u8 = 41;
pub const OP_check_ctor_return: u8 = 42;
pub const OP_check_ctor: u8 = 43;
pub const OP_init_ctor: u8 = 44;
pub const OP_check_brand: u8 = 45;
pub const OP_add_brand: u8 = 46;
pub const OP_return_async: u8 = 47;
pub const OP_throw: u8 = 48;
pub const OP_throw_error: u8 = 49;
pub const OP_eval: u8 = 50;
pub const OP_apply_eval: u8 = 51;
pub const OP_regexp: u8 = 52;
pub const OP_get_super: u8 = 53;
pub const OP_import: u8 = 54;
pub const OP_get_var_undef: u8 = 55;
pub const OP_get_var: u8 = 56;
pub const OP_put_var: u8 = 57;
pub const OP_put_var_init: u8 = 58;
pub const OP_get_ref_value: u8 = 59;
pub const OP_put_ref_value: u8 = 60;
pub const OP_define_var: u8 = 61;
pub const OP_check_define_var: u8 = 62;
pub const OP_define_func: u8 = 63;
pub const OP_get_field: u8 = 64;
pub const OP_get_field2: u8 = 65;
pub const OP_put_field: u8 = 66;
pub const OP_get_private_field: u8 = 67;
pub const OP_put_private_field: u8 = 68;
pub const OP_define_private_field: u8 = 69;
pub const OP_get_array_el: u8 = 70;
pub const OP_get_array_el2: u8 = 71;
pub const OP_put_array_el: u8 = 72;
pub const OP_get_super_value: u8 = 73;
pub const OP_put_super_value: u8 = 74;
pub const OP_define_field: u8 = 75;
pub const OP_set_name: u8 = 76;
pub const OP_set_name_computed: u8 = 77;
pub const OP_set_proto: u8 = 78;
pub const OP_set_home_object: u8 = 79;
pub const OP_define_array_el: u8 = 80;
pub const OP_append: u8 = 81;
pub const OP_copy_data_properties: u8 = 82;
pub const OP_define_method: u8 = 83;
pub const OP_define_method_computed: u8 = 84;
pub const OP_define_class: u8 = 85;
pub const OP_define_class_computed: u8 = 86;
pub const OP_get_loc: u8 = 87;
pub const OP_put_loc: u8 = 88;
pub const OP_set_loc: u8 = 89;
pub const OP_get_arg: u8 = 90;
pub const OP_put_arg: u8 = 91;
pub const OP_set_arg: u8 = 92;
pub const OP_get_var_ref: u8 = 93;
pub const OP_put_var_ref: u8 = 94;
pub const OP_set_var_ref: u8 = 95;
pub const OP_set_loc_uninitialized: u8 = 96;
pub const OP_get_loc_check: u8 = 97;
pub const OP_put_loc_check: u8 = 98;
pub const OP_put_loc_check_init: u8 = 99;
pub const OP_get_var_ref_check: u8 = 100;
pub const OP_put_var_ref_check: u8 = 101;
pub const OP_put_var_ref_check_init: u8 = 102;
pub const OP_close_loc: u8 = 103;
pub const OP_if_false: u8 = 104;
pub const OP_if_true: u8 = 105;
pub const OP_goto: u8 = 106;
pub const OP_catch: u8 = 107;
pub const OP_gosub: u8 = 108;
pub const OP_ret: u8 = 109;
pub const OP_nip_catch: u8 = 110;
pub const OP_check_object: u8 = 111;
pub const OP_to_object: u8 = 112;
pub const OP_to_propkey: u8 = 113;
pub const OP_to_propkey2: u8 = 114;
pub const OP_with_get_var: u8 = 115;
pub const OP_with_put_var: u8 = 116;
pub const OP_with_delete_var: u8 = 117;
pub const OP_with_make_ref: u8 = 118;
pub const OP_with_get_ref: u8 = 119;
pub const OP_with_get_ref_undef: u8 = 120;
pub const OP_make_loc_ref: u8 = 121;
pub const OP_make_arg_ref: u8 = 122;
pub const OP_make_var_ref_ref: u8 = 123;
pub const OP_make_var_ref: u8 = 124;
pub const OP_for_in_start: u8 = 125;
pub const OP_for_of_start: u8 = 126;
pub const OP_for_await_of_start: u8 = 127;
pub const OP_for_in_next: u8 = 128;
pub const OP_for_of_next: u8 = 129;
pub const OP_iterator_get_value_done: u8 = 130;
pub const OP_iterator_close: u8 = 131;
pub const OP_iterator_next: u8 = 132;
pub const OP_iterator_call: u8 = 133;
pub const OP_initial_yield: u8 = 134;
pub const OP_yield: u8 = 135;
pub const OP_yield_star: u8 = 136;
pub const OP_async_yield_star: u8 = 137;
pub const OP_await: u8 = 138;
pub const OP_neg: u8 = 139;
pub const OP_plus: u8 = 140;
pub const OP_dec: u8 = 141;
pub const OP_inc: u8 = 142;
pub const OP_post_dec: u8 = 143;
pub const OP_post_inc: u8 = 144;
pub const OP_dec_loc: u8 = 145;
pub const OP_inc_loc: u8 = 146;
pub const OP_add_loc: u8 = 147;
pub const OP_not: u8 = 148;
pub const OP_lnot: u8 = 149;
pub const OP_typeof: u8 = 150;
pub const OP_delete: u8 = 151;
pub const OP_delete_var: u8 = 152;
pub const OP_mul: u8 = 153;
pub const OP_div: u8 = 154;
pub const OP_mod: u8 = 155;
pub const OP_add: u8 = 156;
pub const OP_sub: u8 = 157;
pub const OP_shl: u8 = 158;
pub const OP_sar: u8 = 159;
pub const OP_shr: u8 = 160;
pub const OP_and: u8 = 161;
pub const OP_xor: u8 = 162;
pub const OP_or: u8 = 163;
pub const OP_pow: u8 = 164;
pub const OP_lt: u8 = 165;
pub const OP_lte: u8 = 166;
pub const OP_gt: u8 = 167;
pub const OP_gte: u8 = 168;
pub const OP_instanceof: u8 = 169;
pub const OP_in: u8 = 170;
pub const OP_eq: u8 = 171;
pub const OP_neq: u8 = 172;
pub const OP_strict_eq: u8 = 173;
pub const OP_strict_neq: u8 = 174;
pub const OP_is_undefined_or_null: u8 = 175;
pub const OP_private_in: u8 = 176;
pub const OP_push_bigint_i32: u8 = 177;
pub const OP_using_dispose_init: u8 = 178;
pub const OP_using_dispose: u8 = 179;
pub const OP_using_dispose_async: u8 = 180;
pub const OP_using_dispose_merge: u8 = 181;
pub const OP_using_dispose_end: u8 = 182;
pub const OP_using_check: u8 = 183;
pub const OP_nop: u8 = 184;
pub const OP_push_minus1: u8 = 185;
pub const OP_push_0: u8 = 186;
pub const OP_push_1: u8 = 187;
pub const OP_push_2: u8 = 188;
pub const OP_push_3: u8 = 189;
pub const OP_push_4: u8 = 190;
pub const OP_push_5: u8 = 191;
pub const OP_push_6: u8 = 192;
pub const OP_push_7: u8 = 193;
pub const OP_push_i8: u8 = 194;
pub const OP_push_i16: u8 = 195;
pub const OP_push_const8: u8 = 196;
pub const OP_fclosure8: u8 = 197;
pub const OP_push_empty_string: u8 = 198;
pub const OP_get_loc8: u8 = 199;
pub const OP_put_loc8: u8 = 200;
pub const OP_set_loc8: u8 = 201;
pub const OP_get_loc0_loc1: u8 = 202;
pub const OP_get_loc0: u8 = 203;
pub const OP_get_loc1: u8 = 204;
pub const OP_get_loc2: u8 = 205;
pub const OP_get_loc3: u8 = 206;
pub const OP_put_loc0: u8 = 207;
pub const OP_put_loc1: u8 = 208;
pub const OP_put_loc2: u8 = 209;
pub const OP_put_loc3: u8 = 210;
pub const OP_set_loc0: u8 = 211;
pub const OP_set_loc1: u8 = 212;
pub const OP_set_loc2: u8 = 213;
pub const OP_set_loc3: u8 = 214;
pub const OP_get_arg0: u8 = 215;
pub const OP_get_arg1: u8 = 216;
pub const OP_get_arg2: u8 = 217;
pub const OP_get_arg3: u8 = 218;
pub const OP_put_arg0: u8 = 219;
pub const OP_put_arg1: u8 = 220;
pub const OP_put_arg2: u8 = 221;
pub const OP_put_arg3: u8 = 222;
pub const OP_set_arg0: u8 = 223;
pub const OP_set_arg1: u8 = 224;
pub const OP_set_arg2: u8 = 225;
pub const OP_set_arg3: u8 = 226;
pub const OP_get_var_ref0: u8 = 227;
pub const OP_get_var_ref1: u8 = 228;
pub const OP_get_var_ref2: u8 = 229;
pub const OP_get_var_ref3: u8 = 230;
pub const OP_put_var_ref0: u8 = 231;
pub const OP_put_var_ref1: u8 = 232;
pub const OP_put_var_ref2: u8 = 233;
pub const OP_put_var_ref3: u8 = 234;
pub const OP_set_var_ref0: u8 = 235;
pub const OP_set_var_ref1: u8 = 236;
pub const OP_set_var_ref2: u8 = 237;
pub const OP_set_var_ref3: u8 = 238;
pub const OP_get_length: u8 = 239;
pub const OP_if_false8: u8 = 240;
pub const OP_if_true8: u8 = 241;
pub const OP_goto8: u8 = 242;
pub const OP_goto16: u8 = 243;
pub const OP_call0: u8 = 244;
pub const OP_call1: u8 = 245;
pub const OP_call2: u8 = 246;
pub const OP_call3: u8 = 247;
pub const OP_is_undefined: u8 = 248;
pub const OP_is_null: u8 = 249;
pub const OP_typeof_is_undefined: u8 = 250;
pub const OP_typeof_is_function: u8 = 251;
pub const OP_COUNT: usize = 252;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpFmt {
    None,
    NoneInt,
    NoneLoc,
    NoneArg,
    NoneVarRef,
    U8,
    I8,
    Loc8,
    Const8,
    Label8,
    U16,
    I16,
    Label16,
    Npop,
    Npopx,
    NpopU16,
    Loc,
    Arg,
    VarRef,
    U32,
    U32x2,
    I32,
    Const,
    Label,
    Atom,
    AtomU8,
    AtomU16,
    AtomLabelU8,
    AtomLabelU16,
    LabelU16,
}
#[derive(Clone, Copy)]
pub struct OpInfo {
    pub size: u8,
    pub n_pop: u8,
    pub n_push: u8,
    pub fmt: OpFmt,
}
pub static OP_INFO: [OpInfo; OP_COUNT] = [
    OpInfo {
        size: 1,
        n_pop: 0,
        n_push: 0,
        fmt: OpFmt::None,
    }, // OP_invalid
    OpInfo {
        size: 5,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::I32,
    }, // OP_push_i32
    OpInfo {
        size: 5,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::Const,
    }, // OP_push_const
    OpInfo {
        size: 5,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::Const,
    }, // OP_fclosure
    OpInfo {
        size: 5,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::Atom,
    }, // OP_push_atom_value
    OpInfo {
        size: 5,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::Atom,
    }, // OP_private_symbol
    OpInfo {
        size: 1,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_undefined
    OpInfo {
        size: 1,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_null
    OpInfo {
        size: 1,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_push_this
    OpInfo {
        size: 1,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_push_false
    OpInfo {
        size: 1,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_push_true
    OpInfo {
        size: 1,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_object
    OpInfo {
        size: 2,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::U8,
    }, // OP_special_object
    OpInfo {
        size: 3,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::U16,
    }, // OP_rest
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 0,
        fmt: OpFmt::None,
    }, // OP_drop
    OpInfo {
        size: 1,
        n_pop: 2,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_nip
    OpInfo {
        size: 1,
        n_pop: 3,
        n_push: 2,
        fmt: OpFmt::None,
    }, // OP_nip1
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 2,
        fmt: OpFmt::None,
    }, // OP_dup
    OpInfo {
        size: 1,
        n_pop: 2,
        n_push: 3,
        fmt: OpFmt::None,
    }, // OP_dup1
    OpInfo {
        size: 1,
        n_pop: 2,
        n_push: 4,
        fmt: OpFmt::None,
    }, // OP_dup2
    OpInfo {
        size: 1,
        n_pop: 3,
        n_push: 6,
        fmt: OpFmt::None,
    }, // OP_dup3
    OpInfo {
        size: 1,
        n_pop: 2,
        n_push: 3,
        fmt: OpFmt::None,
    }, // OP_insert2
    OpInfo {
        size: 1,
        n_pop: 3,
        n_push: 4,
        fmt: OpFmt::None,
    }, // OP_insert3
    OpInfo {
        size: 1,
        n_pop: 4,
        n_push: 5,
        fmt: OpFmt::None,
    }, // OP_insert4
    OpInfo {
        size: 1,
        n_pop: 3,
        n_push: 3,
        fmt: OpFmt::None,
    }, // OP_perm3
    OpInfo {
        size: 1,
        n_pop: 4,
        n_push: 4,
        fmt: OpFmt::None,
    }, // OP_perm4
    OpInfo {
        size: 1,
        n_pop: 5,
        n_push: 5,
        fmt: OpFmt::None,
    }, // OP_perm5
    OpInfo {
        size: 1,
        n_pop: 2,
        n_push: 2,
        fmt: OpFmt::None,
    }, // OP_swap
    OpInfo {
        size: 1,
        n_pop: 4,
        n_push: 4,
        fmt: OpFmt::None,
    }, // OP_swap2
    OpInfo {
        size: 1,
        n_pop: 3,
        n_push: 3,
        fmt: OpFmt::None,
    }, // OP_rot3l
    OpInfo {
        size: 1,
        n_pop: 3,
        n_push: 3,
        fmt: OpFmt::None,
    }, // OP_rot3r
    OpInfo {
        size: 1,
        n_pop: 4,
        n_push: 4,
        fmt: OpFmt::None,
    }, // OP_rot4l
    OpInfo {
        size: 1,
        n_pop: 5,
        n_push: 5,
        fmt: OpFmt::None,
    }, // OP_rot5l
    OpInfo {
        size: 3,
        n_pop: 2,
        n_push: 1,
        fmt: OpFmt::Npop,
    }, // OP_call_constructor
    OpInfo {
        size: 3,
        n_pop: 1,
        n_push: 1,
        fmt: OpFmt::Npop,
    }, // OP_call
    OpInfo {
        size: 3,
        n_pop: 1,
        n_push: 0,
        fmt: OpFmt::Npop,
    }, // OP_tail_call
    OpInfo {
        size: 3,
        n_pop: 2,
        n_push: 1,
        fmt: OpFmt::Npop,
    }, // OP_call_method
    OpInfo {
        size: 3,
        n_pop: 2,
        n_push: 0,
        fmt: OpFmt::Npop,
    }, // OP_tail_call_method
    OpInfo {
        size: 3,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::Npop,
    }, // OP_array_from
    OpInfo {
        size: 3,
        n_pop: 3,
        n_push: 1,
        fmt: OpFmt::U16,
    }, // OP_apply
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 0,
        fmt: OpFmt::None,
    }, // OP_return
    OpInfo {
        size: 1,
        n_pop: 0,
        n_push: 0,
        fmt: OpFmt::None,
    }, // OP_return_undef
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 2,
        fmt: OpFmt::None,
    }, // OP_check_ctor_return
    OpInfo {
        size: 1,
        n_pop: 0,
        n_push: 0,
        fmt: OpFmt::None,
    }, // OP_check_ctor
    OpInfo {
        size: 1,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_init_ctor
    OpInfo {
        size: 1,
        n_pop: 2,
        n_push: 2,
        fmt: OpFmt::None,
    }, // OP_check_brand
    OpInfo {
        size: 1,
        n_pop: 2,
        n_push: 0,
        fmt: OpFmt::None,
    }, // OP_add_brand
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 0,
        fmt: OpFmt::None,
    }, // OP_return_async
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 0,
        fmt: OpFmt::None,
    }, // OP_throw
    OpInfo {
        size: 6,
        n_pop: 0,
        n_push: 0,
        fmt: OpFmt::AtomU8,
    }, // OP_throw_error
    OpInfo {
        size: 5,
        n_pop: 1,
        n_push: 1,
        fmt: OpFmt::NpopU16,
    }, // OP_eval
    OpInfo {
        size: 3,
        n_pop: 2,
        n_push: 1,
        fmt: OpFmt::U16,
    }, // OP_apply_eval
    OpInfo {
        size: 1,
        n_pop: 2,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_regexp
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_get_super
    OpInfo {
        size: 1,
        n_pop: 2,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_import
    OpInfo {
        size: 5,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::Atom,
    }, // OP_get_var_undef
    OpInfo {
        size: 5,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::Atom,
    }, // OP_get_var
    OpInfo {
        size: 5,
        n_pop: 1,
        n_push: 0,
        fmt: OpFmt::Atom,
    }, // OP_put_var
    OpInfo {
        size: 5,
        n_pop: 1,
        n_push: 0,
        fmt: OpFmt::Atom,
    }, // OP_put_var_init
    OpInfo {
        size: 1,
        n_pop: 2,
        n_push: 3,
        fmt: OpFmt::None,
    }, // OP_get_ref_value
    OpInfo {
        size: 1,
        n_pop: 3,
        n_push: 0,
        fmt: OpFmt::None,
    }, // OP_put_ref_value
    OpInfo {
        size: 6,
        n_pop: 0,
        n_push: 0,
        fmt: OpFmt::AtomU8,
    }, // OP_define_var
    OpInfo {
        size: 6,
        n_pop: 0,
        n_push: 0,
        fmt: OpFmt::AtomU8,
    }, // OP_check_define_var
    OpInfo {
        size: 6,
        n_pop: 1,
        n_push: 0,
        fmt: OpFmt::AtomU8,
    }, // OP_define_func
    OpInfo {
        size: 5,
        n_pop: 1,
        n_push: 1,
        fmt: OpFmt::Atom,
    }, // OP_get_field
    OpInfo {
        size: 5,
        n_pop: 1,
        n_push: 2,
        fmt: OpFmt::Atom,
    }, // OP_get_field2
    OpInfo {
        size: 5,
        n_pop: 2,
        n_push: 0,
        fmt: OpFmt::Atom,
    }, // OP_put_field
    OpInfo {
        size: 1,
        n_pop: 2,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_get_private_field
    OpInfo {
        size: 1,
        n_pop: 3,
        n_push: 0,
        fmt: OpFmt::None,
    }, // OP_put_private_field
    OpInfo {
        size: 1,
        n_pop: 3,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_define_private_field
    OpInfo {
        size: 1,
        n_pop: 2,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_get_array_el
    OpInfo {
        size: 1,
        n_pop: 2,
        n_push: 2,
        fmt: OpFmt::None,
    }, // OP_get_array_el2
    OpInfo {
        size: 1,
        n_pop: 3,
        n_push: 0,
        fmt: OpFmt::None,
    }, // OP_put_array_el
    OpInfo {
        size: 1,
        n_pop: 3,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_get_super_value
    OpInfo {
        size: 1,
        n_pop: 4,
        n_push: 0,
        fmt: OpFmt::None,
    }, // OP_put_super_value
    OpInfo {
        size: 5,
        n_pop: 2,
        n_push: 1,
        fmt: OpFmt::Atom,
    }, // OP_define_field
    OpInfo {
        size: 5,
        n_pop: 1,
        n_push: 1,
        fmt: OpFmt::Atom,
    }, // OP_set_name
    OpInfo {
        size: 1,
        n_pop: 2,
        n_push: 2,
        fmt: OpFmt::None,
    }, // OP_set_name_computed
    OpInfo {
        size: 1,
        n_pop: 2,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_set_proto
    OpInfo {
        size: 1,
        n_pop: 2,
        n_push: 2,
        fmt: OpFmt::None,
    }, // OP_set_home_object
    OpInfo {
        size: 1,
        n_pop: 3,
        n_push: 2,
        fmt: OpFmt::None,
    }, // OP_define_array_el
    OpInfo {
        size: 1,
        n_pop: 3,
        n_push: 2,
        fmt: OpFmt::None,
    }, // OP_append
    OpInfo {
        size: 2,
        n_pop: 3,
        n_push: 3,
        fmt: OpFmt::U8,
    }, // OP_copy_data_properties
    OpInfo {
        size: 6,
        n_pop: 2,
        n_push: 1,
        fmt: OpFmt::AtomU8,
    }, // OP_define_method
    OpInfo {
        size: 2,
        n_pop: 3,
        n_push: 1,
        fmt: OpFmt::U8,
    }, // OP_define_method_computed
    OpInfo {
        size: 6,
        n_pop: 2,
        n_push: 2,
        fmt: OpFmt::AtomU8,
    }, // OP_define_class
    OpInfo {
        size: 6,
        n_pop: 3,
        n_push: 3,
        fmt: OpFmt::AtomU8,
    }, // OP_define_class_computed
    OpInfo {
        size: 3,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::Loc,
    }, // OP_get_loc
    OpInfo {
        size: 3,
        n_pop: 1,
        n_push: 0,
        fmt: OpFmt::Loc,
    }, // OP_put_loc
    OpInfo {
        size: 3,
        n_pop: 1,
        n_push: 1,
        fmt: OpFmt::Loc,
    }, // OP_set_loc
    OpInfo {
        size: 3,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::Arg,
    }, // OP_get_arg
    OpInfo {
        size: 3,
        n_pop: 1,
        n_push: 0,
        fmt: OpFmt::Arg,
    }, // OP_put_arg
    OpInfo {
        size: 3,
        n_pop: 1,
        n_push: 1,
        fmt: OpFmt::Arg,
    }, // OP_set_arg
    OpInfo {
        size: 3,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::VarRef,
    }, // OP_get_var_ref
    OpInfo {
        size: 3,
        n_pop: 1,
        n_push: 0,
        fmt: OpFmt::VarRef,
    }, // OP_put_var_ref
    OpInfo {
        size: 3,
        n_pop: 1,
        n_push: 1,
        fmt: OpFmt::VarRef,
    }, // OP_set_var_ref
    OpInfo {
        size: 3,
        n_pop: 0,
        n_push: 0,
        fmt: OpFmt::Loc,
    }, // OP_set_loc_uninitialized
    OpInfo {
        size: 3,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::Loc,
    }, // OP_get_loc_check
    OpInfo {
        size: 3,
        n_pop: 1,
        n_push: 0,
        fmt: OpFmt::Loc,
    }, // OP_put_loc_check
    OpInfo {
        size: 3,
        n_pop: 1,
        n_push: 0,
        fmt: OpFmt::Loc,
    }, // OP_put_loc_check_init
    OpInfo {
        size: 3,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::VarRef,
    }, // OP_get_var_ref_check
    OpInfo {
        size: 3,
        n_pop: 1,
        n_push: 0,
        fmt: OpFmt::VarRef,
    }, // OP_put_var_ref_check
    OpInfo {
        size: 3,
        n_pop: 1,
        n_push: 0,
        fmt: OpFmt::VarRef,
    }, // OP_put_var_ref_check_init
    OpInfo {
        size: 3,
        n_pop: 0,
        n_push: 0,
        fmt: OpFmt::Loc,
    }, // OP_close_loc
    OpInfo {
        size: 5,
        n_pop: 1,
        n_push: 0,
        fmt: OpFmt::Label,
    }, // OP_if_false
    OpInfo {
        size: 5,
        n_pop: 1,
        n_push: 0,
        fmt: OpFmt::Label,
    }, // OP_if_true
    OpInfo {
        size: 5,
        n_pop: 0,
        n_push: 0,
        fmt: OpFmt::Label,
    }, // OP_goto
    OpInfo {
        size: 5,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::Label,
    }, // OP_catch
    OpInfo {
        size: 5,
        n_pop: 0,
        n_push: 0,
        fmt: OpFmt::Label,
    }, // OP_gosub
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 0,
        fmt: OpFmt::None,
    }, // OP_ret
    OpInfo {
        size: 1,
        n_pop: 2,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_nip_catch
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_check_object
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_to_object
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_to_propkey
    OpInfo {
        size: 1,
        n_pop: 2,
        n_push: 2,
        fmt: OpFmt::None,
    }, // OP_to_propkey2
    OpInfo {
        size: 10,
        n_pop: 1,
        n_push: 0,
        fmt: OpFmt::AtomLabelU8,
    }, // OP_with_get_var
    OpInfo {
        size: 10,
        n_pop: 2,
        n_push: 1,
        fmt: OpFmt::AtomLabelU8,
    }, // OP_with_put_var
    OpInfo {
        size: 10,
        n_pop: 1,
        n_push: 0,
        fmt: OpFmt::AtomLabelU8,
    }, // OP_with_delete_var
    OpInfo {
        size: 10,
        n_pop: 1,
        n_push: 0,
        fmt: OpFmt::AtomLabelU8,
    }, // OP_with_make_ref
    OpInfo {
        size: 10,
        n_pop: 1,
        n_push: 0,
        fmt: OpFmt::AtomLabelU8,
    }, // OP_with_get_ref
    OpInfo {
        size: 10,
        n_pop: 1,
        n_push: 0,
        fmt: OpFmt::AtomLabelU8,
    }, // OP_with_get_ref_undef
    OpInfo {
        size: 7,
        n_pop: 0,
        n_push: 2,
        fmt: OpFmt::AtomU16,
    }, // OP_make_loc_ref
    OpInfo {
        size: 7,
        n_pop: 0,
        n_push: 2,
        fmt: OpFmt::AtomU16,
    }, // OP_make_arg_ref
    OpInfo {
        size: 7,
        n_pop: 0,
        n_push: 2,
        fmt: OpFmt::AtomU16,
    }, // OP_make_var_ref_ref
    OpInfo {
        size: 5,
        n_pop: 0,
        n_push: 2,
        fmt: OpFmt::Atom,
    }, // OP_make_var_ref
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_for_in_start
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 3,
        fmt: OpFmt::None,
    }, // OP_for_of_start
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 3,
        fmt: OpFmt::None,
    }, // OP_for_await_of_start
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 3,
        fmt: OpFmt::None,
    }, // OP_for_in_next
    OpInfo {
        size: 2,
        n_pop: 3,
        n_push: 5,
        fmt: OpFmt::U8,
    }, // OP_for_of_next
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 2,
        fmt: OpFmt::None,
    }, // OP_iterator_get_value_done
    OpInfo {
        size: 1,
        n_pop: 3,
        n_push: 0,
        fmt: OpFmt::None,
    }, // OP_iterator_close
    OpInfo {
        size: 1,
        n_pop: 4,
        n_push: 4,
        fmt: OpFmt::None,
    }, // OP_iterator_next
    OpInfo {
        size: 2,
        n_pop: 4,
        n_push: 5,
        fmt: OpFmt::U8,
    }, // OP_iterator_call
    OpInfo {
        size: 1,
        n_pop: 0,
        n_push: 0,
        fmt: OpFmt::None,
    }, // OP_initial_yield
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 2,
        fmt: OpFmt::None,
    }, // OP_yield
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 2,
        fmt: OpFmt::None,
    }, // OP_yield_star
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 2,
        fmt: OpFmt::None,
    }, // OP_async_yield_star
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_await
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_neg
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_plus
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_dec
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_inc
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 2,
        fmt: OpFmt::None,
    }, // OP_post_dec
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 2,
        fmt: OpFmt::None,
    }, // OP_post_inc
    OpInfo {
        size: 2,
        n_pop: 0,
        n_push: 0,
        fmt: OpFmt::Loc8,
    }, // OP_dec_loc
    OpInfo {
        size: 2,
        n_pop: 0,
        n_push: 0,
        fmt: OpFmt::Loc8,
    }, // OP_inc_loc
    OpInfo {
        size: 2,
        n_pop: 1,
        n_push: 0,
        fmt: OpFmt::Loc8,
    }, // OP_add_loc
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_not
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_lnot
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_typeof
    OpInfo {
        size: 1,
        n_pop: 2,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_delete
    OpInfo {
        size: 5,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::Atom,
    }, // OP_delete_var
    OpInfo {
        size: 1,
        n_pop: 2,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_mul
    OpInfo {
        size: 1,
        n_pop: 2,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_div
    OpInfo {
        size: 1,
        n_pop: 2,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_mod
    OpInfo {
        size: 1,
        n_pop: 2,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_add
    OpInfo {
        size: 1,
        n_pop: 2,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_sub
    OpInfo {
        size: 1,
        n_pop: 2,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_shl
    OpInfo {
        size: 1,
        n_pop: 2,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_sar
    OpInfo {
        size: 1,
        n_pop: 2,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_shr
    OpInfo {
        size: 1,
        n_pop: 2,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_and
    OpInfo {
        size: 1,
        n_pop: 2,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_xor
    OpInfo {
        size: 1,
        n_pop: 2,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_or
    OpInfo {
        size: 1,
        n_pop: 2,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_pow
    OpInfo {
        size: 1,
        n_pop: 2,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_lt
    OpInfo {
        size: 1,
        n_pop: 2,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_lte
    OpInfo {
        size: 1,
        n_pop: 2,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_gt
    OpInfo {
        size: 1,
        n_pop: 2,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_gte
    OpInfo {
        size: 1,
        n_pop: 2,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_instanceof
    OpInfo {
        size: 1,
        n_pop: 2,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_in
    OpInfo {
        size: 1,
        n_pop: 2,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_eq
    OpInfo {
        size: 1,
        n_pop: 2,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_neq
    OpInfo {
        size: 1,
        n_pop: 2,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_strict_eq
    OpInfo {
        size: 1,
        n_pop: 2,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_strict_neq
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_is_undefined_or_null
    OpInfo {
        size: 1,
        n_pop: 2,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_private_in
    OpInfo {
        size: 5,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::I32,
    }, // OP_push_bigint_i32
    OpInfo {
        size: 1,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_using_dispose_init
    OpInfo {
        size: 3,
        n_pop: 1,
        n_push: 1,
        fmt: OpFmt::Loc,
    }, // OP_using_dispose
    OpInfo {
        size: 3,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::Loc,
    }, // OP_using_dispose_async
    OpInfo {
        size: 1,
        n_pop: 2,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_using_dispose_merge
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 0,
        fmt: OpFmt::None,
    }, // OP_using_dispose_end
    OpInfo {
        size: 2,
        n_pop: 1,
        n_push: 2,
        fmt: OpFmt::U8,
    }, // OP_using_check
    OpInfo {
        size: 1,
        n_pop: 0,
        n_push: 0,
        fmt: OpFmt::None,
    }, // OP_nop
    OpInfo {
        size: 1,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::NoneInt,
    }, // OP_push_minus1
    OpInfo {
        size: 1,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::NoneInt,
    }, // OP_push_0
    OpInfo {
        size: 1,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::NoneInt,
    }, // OP_push_1
    OpInfo {
        size: 1,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::NoneInt,
    }, // OP_push_2
    OpInfo {
        size: 1,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::NoneInt,
    }, // OP_push_3
    OpInfo {
        size: 1,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::NoneInt,
    }, // OP_push_4
    OpInfo {
        size: 1,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::NoneInt,
    }, // OP_push_5
    OpInfo {
        size: 1,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::NoneInt,
    }, // OP_push_6
    OpInfo {
        size: 1,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::NoneInt,
    }, // OP_push_7
    OpInfo {
        size: 2,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::I8,
    }, // OP_push_i8
    OpInfo {
        size: 3,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::I16,
    }, // OP_push_i16
    OpInfo {
        size: 2,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::Const8,
    }, // OP_push_const8
    OpInfo {
        size: 2,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::Const8,
    }, // OP_fclosure8
    OpInfo {
        size: 1,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_push_empty_string
    OpInfo {
        size: 2,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::Loc8,
    }, // OP_get_loc8
    OpInfo {
        size: 2,
        n_pop: 1,
        n_push: 0,
        fmt: OpFmt::Loc8,
    }, // OP_put_loc8
    OpInfo {
        size: 2,
        n_pop: 1,
        n_push: 1,
        fmt: OpFmt::Loc8,
    }, // OP_set_loc8
    OpInfo {
        size: 1,
        n_pop: 0,
        n_push: 2,
        fmt: OpFmt::NoneLoc,
    }, // OP_get_loc0_loc1
    OpInfo {
        size: 1,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::NoneLoc,
    }, // OP_get_loc0
    OpInfo {
        size: 1,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::NoneLoc,
    }, // OP_get_loc1
    OpInfo {
        size: 1,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::NoneLoc,
    }, // OP_get_loc2
    OpInfo {
        size: 1,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::NoneLoc,
    }, // OP_get_loc3
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 0,
        fmt: OpFmt::NoneLoc,
    }, // OP_put_loc0
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 0,
        fmt: OpFmt::NoneLoc,
    }, // OP_put_loc1
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 0,
        fmt: OpFmt::NoneLoc,
    }, // OP_put_loc2
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 0,
        fmt: OpFmt::NoneLoc,
    }, // OP_put_loc3
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 1,
        fmt: OpFmt::NoneLoc,
    }, // OP_set_loc0
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 1,
        fmt: OpFmt::NoneLoc,
    }, // OP_set_loc1
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 1,
        fmt: OpFmt::NoneLoc,
    }, // OP_set_loc2
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 1,
        fmt: OpFmt::NoneLoc,
    }, // OP_set_loc3
    OpInfo {
        size: 1,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::NoneArg,
    }, // OP_get_arg0
    OpInfo {
        size: 1,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::NoneArg,
    }, // OP_get_arg1
    OpInfo {
        size: 1,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::NoneArg,
    }, // OP_get_arg2
    OpInfo {
        size: 1,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::NoneArg,
    }, // OP_get_arg3
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 0,
        fmt: OpFmt::NoneArg,
    }, // OP_put_arg0
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 0,
        fmt: OpFmt::NoneArg,
    }, // OP_put_arg1
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 0,
        fmt: OpFmt::NoneArg,
    }, // OP_put_arg2
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 0,
        fmt: OpFmt::NoneArg,
    }, // OP_put_arg3
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 1,
        fmt: OpFmt::NoneArg,
    }, // OP_set_arg0
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 1,
        fmt: OpFmt::NoneArg,
    }, // OP_set_arg1
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 1,
        fmt: OpFmt::NoneArg,
    }, // OP_set_arg2
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 1,
        fmt: OpFmt::NoneArg,
    }, // OP_set_arg3
    OpInfo {
        size: 1,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::NoneVarRef,
    }, // OP_get_var_ref0
    OpInfo {
        size: 1,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::NoneVarRef,
    }, // OP_get_var_ref1
    OpInfo {
        size: 1,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::NoneVarRef,
    }, // OP_get_var_ref2
    OpInfo {
        size: 1,
        n_pop: 0,
        n_push: 1,
        fmt: OpFmt::NoneVarRef,
    }, // OP_get_var_ref3
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 0,
        fmt: OpFmt::NoneVarRef,
    }, // OP_put_var_ref0
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 0,
        fmt: OpFmt::NoneVarRef,
    }, // OP_put_var_ref1
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 0,
        fmt: OpFmt::NoneVarRef,
    }, // OP_put_var_ref2
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 0,
        fmt: OpFmt::NoneVarRef,
    }, // OP_put_var_ref3
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 1,
        fmt: OpFmt::NoneVarRef,
    }, // OP_set_var_ref0
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 1,
        fmt: OpFmt::NoneVarRef,
    }, // OP_set_var_ref1
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 1,
        fmt: OpFmt::NoneVarRef,
    }, // OP_set_var_ref2
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 1,
        fmt: OpFmt::NoneVarRef,
    }, // OP_set_var_ref3
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_get_length
    OpInfo {
        size: 2,
        n_pop: 1,
        n_push: 0,
        fmt: OpFmt::Label8,
    }, // OP_if_false8
    OpInfo {
        size: 2,
        n_pop: 1,
        n_push: 0,
        fmt: OpFmt::Label8,
    }, // OP_if_true8
    OpInfo {
        size: 2,
        n_pop: 0,
        n_push: 0,
        fmt: OpFmt::Label8,
    }, // OP_goto8
    OpInfo {
        size: 3,
        n_pop: 0,
        n_push: 0,
        fmt: OpFmt::Label16,
    }, // OP_goto16
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 1,
        fmt: OpFmt::Npopx,
    }, // OP_call0
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 1,
        fmt: OpFmt::Npopx,
    }, // OP_call1
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 1,
        fmt: OpFmt::Npopx,
    }, // OP_call2
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 1,
        fmt: OpFmt::Npopx,
    }, // OP_call3
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_is_undefined
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_is_null
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_typeof_is_undefined
    OpInfo {
        size: 1,
        n_pop: 1,
        n_push: 1,
        fmt: OpFmt::None,
    }, // OP_typeof_is_function
];
