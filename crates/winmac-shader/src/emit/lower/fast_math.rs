//! Exact shortcuts in the float lowering ([`Mac::fast_math`],
//! `emit::Options::fast_math`, `WINMAC_FAST_MATH=1`): `max_min` and
//! `legacy_mul`, for this line's float mode.
//!
//! The console runs with IEEE mode off and reads 32-bit denormals as zeros.
//! The host does neither, so [`Lower::max_min`] flushes both operands and
//! orders -0 below +0 (a compare and a select on the bits), and
//! [`Lower::legacy_mul`] tests both operands' exponent bits for a zero
//! (`0 × anything = +0`). Where an operand is known, part of that cannot
//! change the result, and is left out:
//!
//! * the same value twice ([`Lower::same_sources`]: both sources the same
//!   operand with the same modifiers, the title's `v_max_f32 x, x clamp`
//!   saturate): a minimum or maximum then sees two zeros of one sign, so
//!   the fix-up for zeros of opposite signs gives what the host's
//!   operation gives; a legacy square is the plain square, which is +0
//!   wherever the operand's exponent bits are 0 (the square of a zero, or
//!   of a denormal, at most 2^-252, rounds to +0 in any denormal mode);
//! * a minimum or maximum with a constant whose exponent bits are not all 0
//!   (a normal number, an infinity, a NaN): no zero after the flush, so the
//!   fix-up never applies. Where that constant beats every denormal (a
//!   maximum with a positive one, a minimum with a negative one), the other
//!   operand's flush is left out too: a denormal and the zero it flushes to
//!   both give the constant, and so does a NaN;
//! * a legacy multiply with a constant whose exponent bits are 0: +0;
//! * a legacy multiply of a positive normal constant and a value converted
//!   from an integer ([`Known::from_int`]: +0, or finite and at least 1 in
//!   size, never -0): the plain product is +0 exactly where the integer is
//!   0, and the legacy test says the same.
//!
//! Constants are known as the lowering makes float operands of literals and
//! inline constants: an integer constant cast to a float
//! ([`Lower::as_float`]). Nothing else is assumed of the host: its
//! minimum, maximum and product are used as before, on the same operands
//! wherever the result could differ.
//!
//! A float compare would treat a denormal constant as no zero; here a
//! constant's exponent bits decide, as
//! the lowering's own tests do.
//!
//! # Values known flushed
//!
//! Mac ([`Mac::fast_flush`], `emit::Options::fast_flush`,
//! `WINMAC_FAST_FLUSH=1`; this line's, in the same spirit). The flush
//! ([`Lower::ftz`]: five instructions on the bits) is the identity on a
//! value that is no denormal, and some values the lowering makes cannot
//! be one ([`Known::flushed`]):
//!
//! * what the flush itself gives;
//! * a minimum or maximum ([`Lower::max_min`], with or without the
//!   shortcuts above) and a median ([`Lower::med3`]): the host's operation
//!   gives one of its operands, which are flushed, or a NaN, or the
//!   fix-up's zero; where a shortcut keeps an operand unflushed, the
//!   constant beats it and a denormal gives the constant;
//! * a result after the output modifier, which flushes ([`Lower::write_f`]),
//!   and a clamp to [0, 1] of a flushed value (it gives the value, 0 or 1);
//! * a value converted from an integer ([`Known::from_int`]);
//! * a constant: its flush is worked out here, as a constant.
//!
//! So `v_max3_f32` flushes its first result no more, nor does a minimum of
//! a maximum (`min(max(x, 0), 1)` written as two instructions) or a
//! median of a clamp.

use super::*;

/// 32-bit float exponent bits.
const EXP: u32 = 0x7F80_0000;
/// 32-bit float magnitude bound (`2^60`): two bounded values multiplied or
/// added cannot overflow `f32` (`2^120 < 2^128`), so their product/sum stays finite.
const BOUNDED_MAX: u32 = 0x5D80_0000;

/// Unbiased exponent ceiling `E` (`|f32::from_bits(bits)| < 2^(E + 1)`) for a
/// finite 32-bit float constant, or `None` for `±Inf` / `NaN`.
pub(super) fn const_exp_bound(bits: u32) -> Option<i16> {
    if (bits & EXP) == EXP {
        return None;
    }
    let be = ((bits >> 23) & 0xFF) as i16;
    Some(if (bits & 0x7FFF_FFFF) == 0 {
        -127
    } else if be == 0 {
        -126
    } else {
        be - 127
    })
}

/// What the lowering knows of float values it made ([`Mac::fast_math`]).
#[derive(Default)]
pub(super) struct Known {
    /// Float casts of integer constants, by their bits.
    pub consts: Map<V, u32>,
    /// Values converted from integers (`v_cvt_f32_*`): +0, or finite and at
    /// least 1 in size.
    pub from_int: Set<V>,
    /// Values that are no denormal ([`Mac::fast_flush`]; the module notes).
    pub flushed: Set<V>,
    /// Values guaranteed neither `±Inf` nor `NaN`.
    pub finite: Set<V>,
    /// Values guaranteed finite with `|x| <= 2^60` (one mul/add stays finite).
    pub bounded: Set<V>,
    /// Values guaranteed non-negative (`>= +0.0`, never `-0.0` or negative;
    /// may still be `+Inf` or `NaN` unless also in `finite`).
    pub non_neg: Set<V>,
    /// Values guaranteed not `NaN`, not `-Inf`, and `> -2^(El + 1)`.
    pub lower_exp: Map<V, i16>,
    /// Values guaranteed not `NaN`, not `+Inf`, and `< +2^(Eu + 1)`.
    pub upper_exp: Map<V, i16>,
}

impl Lower<'_> {
    /// Notes that `f`, a float cast of `x`, is a constant where `x` is one.
    pub(super) fn note_float_const(&mut self, x: V, f: V) {
        if let Some(k) = self.s.m.int_value(x) {
            let bits = k as u32;
            self.known.consts.insert(f, bits);
            if self.x.mac.agx_fast_valu
                && let Some(e) = const_exp_bound(bits)
            {
                self.note_symmetric_exp(f, e);
                if (bits & 0x7FFF_FFFF) <= BOUNDED_MAX {
                    self.known.bounded.insert(f);
                }
                if bits & 0x8000_0000 == 0 {
                    self.known.non_neg.insert(f);
                }
            }
        }
    }

    /// Notes that `f` is a value converted from an integer (`v_cvt_f32_*`).
    pub(super) fn note_from_int(&mut self, f: V) {
        self.known.from_int.insert(f);
        if self.x.mac.agx_fast_valu {
            self.note_symmetric_exp(f, 31);
        }
    }

    /// Notes symmetric finite magnitude bound `|f| < 2^(exp + 1)`.
    pub(super) fn note_symmetric_exp(&mut self, f: V, exp: i16) {
        let e = exp.clamp(-127, 127);
        self.known.lower_exp.insert(f, e);
        self.known.upper_exp.insert(f, e);
        self.known.finite.insert(f);
        if e <= 60 {
            self.known.bounded.insert(f);
        }
    }

    /// Notes one- or two-sided exponent bounds (`> -2^(lo+1)`, `< +2^(hi+1)`).
    pub(super) fn note_exp_bounds(&mut self, f: V, lo: Option<i16>, hi: Option<i16>) {
        if let Some(l) = lo {
            self.known.lower_exp.insert(f, l.clamp(-127, 127));
        }
        if let Some(u) = hi {
            self.known.upper_exp.insert(f, u.clamp(-127, 127));
        }
        if let Some(m) = self.max_exp(f) {
            self.known.finite.insert(f);
            if m <= 60 {
                self.known.bounded.insert(f);
            }
        }
    }

    pub(super) fn lower_exp(&self, v: V) -> Option<i16> {
        self.known
            .lower_exp
            .get(&v)
            .copied()
            .or_else(|| self.s.m.f32_bits(v).and_then(const_exp_bound))
    }

    pub(super) fn upper_exp(&self, v: V) -> Option<i16> {
        self.known
            .upper_exp
            .get(&v)
            .copied()
            .or_else(|| self.s.m.f32_bits(v).and_then(const_exp_bound))
    }

    pub(super) fn max_exp(&self, v: V) -> Option<i16> {
        match (self.lower_exp(v), self.upper_exp(v)) {
            (Some(l), Some(u)) => Some(l.max(u)),
            _ => None,
        }
    }

    /// Notes that `f` is no denormal (the module notes, "Values known
    /// flushed"), with [`Mac::fast_flush`] or [`Mac::agx_fast_valu`].
    pub(super) fn note_flushed(&mut self, f: V) {
        if self.x.mac.fast_flush || self.x.mac.agx_fast_valu {
            self.known.flushed.insert(f);
        }
    }

    /// Whether `v` is guaranteed neither `±Inf` nor `NaN`.
    pub(super) fn is_finite(&self, v: V) -> bool {
        self.known.finite.contains(&v)
            || self.known.bounded.contains(&v)
            || self.known.from_int.contains(&v)
            || self.max_exp(v).is_some()
    }

    /// Whether `v` is guaranteed finite with `|v| <= 2^60`.
    pub(super) fn is_bounded(&self, v: V) -> bool {
        self.known.bounded.contains(&v)
            || self.known.from_int.contains(&v)
            || self.max_exp(v).is_some_and(|e| e <= 60)
    }

    /// Whether `v` is guaranteed not to be a 32-bit denormal.
    pub(super) fn is_flushed(&self, v: V) -> bool {
        self.known.flushed.contains(&v) || self.known.from_int.contains(&v)
    }

    /// Whether `v` is guaranteed `>= +0.0` (never negative and never `-0.0`).
    pub(super) fn is_non_neg(&self, v: V) -> bool {
        self.known.non_neg.contains(&v)
            || self
                .s
                .m
                .f32_bits(v)
                .is_some_and(|b| (b & EXP) != EXP && (b & 0x8000_0000) == 0)
    }

    /// Propagates known float properties across `abs` / `neg` source modifiers.
    pub(super) fn note_float_props(
        &mut self,
        f: V,
        flushed: bool,
        finite: bool,
        bounded: bool,
        non_neg: bool,
    ) {
        if flushed {
            self.note_flushed(f);
        }
        if finite {
            self.known.finite.insert(f);
        }
        if bounded {
            self.known.bounded.insert(f);
        }
        if non_neg {
            self.known.non_neg.insert(f);
        }
    }

    /// Whether the host compares non-constant operands with 32-bit denormals
    /// as zeros (`agx_fast_valu` on Apple GPUs, family 7–10).
    pub(super) fn daz(&self, operands: &[V]) -> bool {
        self.x.mac.agx_fast_valu && !operands.iter().any(|&v| self.s.m.maybe_constant(v))
    }

    /// Applies `abs` / `neg` source modifiers and propagates known float
    /// properties and exponent bounds when `agx_fast_valu` is enabled.
    pub(super) fn apply_float_mods(&mut self, mut f: V, abs: bool, neg: bool) -> V {
        let (flushed, finite, bounded, mut non_neg, mut lo, mut hi) = if self.x.mac.agx_fast_valu {
            (
                self.is_flushed(f),
                self.is_finite(f),
                self.is_bounded(f),
                self.is_non_neg(f),
                self.lower_exp(f),
                self.upper_exp(f),
            )
        } else {
            (false, false, false, false, None, None)
        };
        if abs {
            if self.x.mac.agx_fast_valu {
                let m = self.max_exp(f);
                let non_nan = lo.is_some() || hi.is_some();
                lo = non_nan.then_some(-127);
                hi = m;
                non_neg = true;
            }
            f = self.unary(6, f);
        }
        if neg {
            let z = self.s.m.f32(0x8000_0000);
            f = self.s.m.bin(self.cur, Bin::Sub, z, f);
            if self.x.mac.agx_fast_valu {
                non_neg = false;
                (lo, hi) = (hi, lo);
            }
        }
        if self.x.mac.agx_fast_valu {
            self.note_exp_bounds(f, lo, hi);
            self.note_float_props(f, flushed, finite, bounded, non_neg);
        }
        f
    }

    /// [`Lower::ftz`] with bitcast or Apple DAZ `fcmp oeq` denormal detection.
    pub(super) fn ftz_impl(&mut self, f: V) -> V {
        let c = self.cur;
        let x = self.as_int(f);
        let den = if self.daz(&[f]) {
            let fzero = self.s.m.f32(0);
            self.s.m.cmp(c, pred::OEQ, f, fzero)
        } else {
            let (exp, zero) = (self.s.m.i32(EXP), self.s.m.i32(0));
            let e = self.s.m.bin(c, Bin::And, x, exp);
            self.s.m.cmp(c, pred::EQ, e, zero)
        };
        let sign = self.s.m.i32(0x8000_0000);
        let s = self.s.m.bin(c, Bin::And, x, sign);
        let r = self.s.m.select(c, den, s, x);
        let r = self.as_float(r);
        self.note_flushed(r);
        r
    }

    /// Signed-zero tie-break for [`Lower::max_min_flushed`].
    pub(super) fn max_min_flushed_impl(&mut self, max: bool, a: V, b: V) -> V {
        let c = self.cur;
        let r = self.binary(if max { 35 } else { 36 }, a, b);
        let (ia, ib) = (self.as_int(a), self.as_int(b));
        let op = if max { Bin::And } else { Bin::Or };
        if self.x.mac.agx_fast_valu {
            let tie = self.s.m.bin(c, op, ia, ib);
            let tie = self.as_float(tie);
            let equal = self.s.m.cmp(c, pred::OEQ, a, b);
            return self.s.m.select(c, equal, tie, r);
        }
        let either = self.s.m.bin(c, Bin::Or, ia, ib);
        let magnitude = self.s.m.i32(0x7FFF_FFFF);
        let either = self.s.m.bin(c, Bin::And, either, magnitude);
        let zero = self.s.m.i32(0);
        let zeros = self.s.m.cmp(c, pred::EQ, either, zero);
        let sign = self.s.m.bin(c, op, ia, ib);
        let signed = self.as_float(sign);
        self.s.m.select(c, zeros, signed, r)
    }

    /// [`Lower::med3`] implementation, flushing once on Apple DAZ hosts.
    pub(super) fn med3_impl(&mut self, a: V, b: V, third: V) -> V {
        let c = self.cur;
        let after = self.daz(&[a, b, third]);
        let (a, b, third) = if after {
            (a, b, third)
        } else {
            (self.ftz(a), self.ftz(b), self.ftz(third))
        };
        let lo = self.max_min_flushed(false, a, b);
        let hi = self.max_min_flushed(true, a, b);
        let t = self.max_min_flushed(false, hi, third);
        let median = self.max_min_flushed(true, lo, t);
        let r = if self.x.mac.agx_fast_valu && self.is_finite(a) && self.is_finite(b) && self.is_finite(third) {
            median
        } else {
            let least = self.max_min_flushed(false, lo, third);
            match self.med3_nan_pred(a, b, third) {
                Some(nan) => self.s.m.select(c, nan, least, median),
                None => median,
            }
        };
        let r = if after { self.ftz(r) } else { r };
        self.note_flushed(r);
        r
    }

    /// [`Lower::legacy_mul`] fallback with zero-exponent or DAZ `fcmp oeq` check.
    pub(super) fn legacy_mul_fallback(&mut self, a: V, b: V) -> V {
        let c = self.cur;
        let m = self.s.m.bin(c, Bin::Mul, a, b);
        let z = if self.x.mac.agx_fast_valu {
            self.legacy_zero_cond(a, b)
        } else {
            let exp = self.s.m.i32(EXP);
            let izero = self.s.m.i32(0);
            let is_zero = |l: &mut Self, v: V| {
                let bits = l.as_int(v);
                let e = l.s.m.bin(c, Bin::And, bits, exp);
                l.s.m.cmp(c, pred::EQ, e, izero)
            };
            let az = is_zero(self, a);
            let bz = is_zero(self, b);
            self.s.m.bin(c, Bin::Or, az, bz)
        };
        let zero = self.s.m.f32(0);
        self.s.m.select(c, z, zero, m)
    }

    /// [`Lower::ftz`] of a value known: itself, or a constant's flush as a
    /// constant; `None` otherwise, or without [`Mac::fast_flush`] /
    /// [`Mac::agx_fast_valu`].
    pub(super) fn ftz_known(&mut self, f: V) -> Option<V> {
        if !self.x.mac.fast_flush && !self.x.mac.agx_fast_valu {
            return None;
        }
        if self.known.flushed.contains(&f) || self.known.from_int.contains(&f) {
            return Some(f);
        }
        let k = self
            .known
            .consts
            .get(&f)
            .copied()
            .or_else(|| self.x.mac.agx_fast_valu.then(|| self.s.m.f32_bits(f)).flatten())?;
        if k & EXP != 0 {
            self.known.flushed.insert(f);
            return Some(f);
        }
        let r = if self.x.mac.agx_fast_valu {
            let r = self.s.m.f32(k & 0x8000_0000);
            self.note_symmetric_exp(r, -127);
            r
        } else {
            let zero = self.s.m.i32(k & 0x8000_0000);
            self.as_float(zero)
        };
        self.known.flushed.insert(r);
        Some(r)
    }

    /// The output modifier `clamp` (DXIL `saturate`) of `f`: no denormal
    /// where `f` is none ([`Mac::fast_flush`]); with [`Mac::agx_fast_valu`],
    /// always in `[+0.0, 1.0]` (finite, bounded, non-negative, flushed).
    pub(super) fn saturate_known(&mut self, f: V) -> V {
        let r = self.unary(7, f);
        if self.x.mac.agx_fast_valu {
            self.note_symmetric_exp(r, 0);
            self.known.non_neg.insert(r);
            self.note_flushed(r);
        } else if self.known.flushed.contains(&f) || self.known.from_int.contains(&f) {
            self.note_flushed(r);
        }
        r
    }

    /// The bits of a float constant operand, with [`Mac::fast_math`] or
    /// [`Mac::agx_fast_valu`].
    fn known_bits(&self, v: V) -> Option<u32> {
        if self.x.mac.agx_fast_valu {
            return self
                .known
                .consts
                .get(&v)
                .copied()
                .or_else(|| self.s.m.f32_bits(v));
        }
        self.x
            .mac
            .fast_math
            .then(|| self.known.consts.get(&v).copied())
            .flatten()
    }

    /// Whether sources 0 and 1 of `inst` are one value: the same operand,
    /// the same modifiers, no DPP or SDWA, with [`Mac::fast_math`].
    pub(super) fn same_sources(&self, inst: &Inst) -> bool {
        let Fields::Valu(v) = &inst.fields else {
            return false;
        };
        let bit = |m: u8, k: u8| m >> k & 1;
        self.x.mac.fast_math
            && self.src0.is_none()
            && v.dpp.is_none()
            && v.sdwa.is_none()
            && v.src.len() >= 2
            && v.src[0] == v.src[1]
            && bit(v.abs, 0) == bit(v.abs, 1)
            && bit(v.neg, 0) == bit(v.neg, 1)
    }

    /// [`Lower::max_min`] where an operand makes part of it unnecessary (the
    /// module notes); `None`: as before.
    pub(super) fn max_min_known(&mut self, max: bool, a: V, b: V) -> Option<V> {
        if !self.x.mac.fast_math {
            return None;
        }
        let op = if max { 35 } else { 36 };
        if a == b {
            let f = self.ftz(a);
            return Some(self.binary(op, f, f));
        }
        // A constant that beats every denormal: positive for a maximum,
        // negative for a minimum (infinities included, NaNs not).
        let beats = |k: u32| {
            let size = k & 0x7FFF_FFFF;
            (0x0080_0000..=EXP).contains(&size) && (k >> 31 == 0) == max
        };
        // The operands keep their order (a NaN's payload is the host's choice).
        for constant_second in [true, false] {
            let (constant, other) = if constant_second { (b, a) } else { (a, b) };
            let Some(k) = self.known_bits(constant).filter(|k| k & EXP != 0) else {
                continue;
            };
            let other = if beats(k) { other } else { self.ftz(other) };
            let (x, y) = if constant_second { (other, constant) } else { (constant, other) };
            return Some(self.binary(op, x, y));
        }
        None
    }

    /// [`Lower::legacy_mul`] where an operand decides it (the module notes);
    /// `None`: as before.
    pub(super) fn legacy_mul_known(&mut self, a: V, b: V) -> Option<V> {
        if !self.x.mac.fast_math && !self.x.mac.agx_fast_valu {
            return None;
        }
        let zero_exp = |l: &Self, v: V| l.known_bits(v).is_some_and(|k| k & EXP == 0);
        if zero_exp(self, a) || zero_exp(self, b) {
            let z = self.s.m.f32(0);
            if self.x.mac.agx_fast_valu {
                self.note_symmetric_exp(z, -127);
                self.known.non_neg.insert(z);
                self.note_flushed(z);
            }
            return Some(z);
        }
        let positive_normal = |l: &Self, v: V| l.known_bits(v).is_some_and(|k| (0x0080_0000..EXP).contains(&k));
        let int = |l: &Self, v: V| l.known.from_int.contains(&v);
        if a == b || positive_normal(self, a) && int(self, b) || positive_normal(self, b) && int(self, a) {
            return Some(self.s.m.bin(self.cur, Bin::Mul, a, b));
        }
        // Under Apple GPU DAZ (`agx_fast_valu`), two finite non-negative
        // operands (or a positive normal constant times a finite non-negative
        // or integer-converted operand) cannot produce `0 * Inf`, `0 * NaN`,
        // or `-0.0`, and hardware flushes denormal inputs/outputs to `+0.0`.
        // Guard against folding two constant operands on the host CPU.
        if self.x.mac.agx_fast_valu
            && !(self.s.m.maybe_constant(a) && self.s.m.maybe_constant(b))
            && self.is_finite(a)
            && self.is_finite(b)
            && ((self.is_non_neg(a) && self.is_non_neg(b))
                || (positive_normal(self, a) && (self.is_non_neg(b) || int(self, b)))
                || (positive_normal(self, b) && (self.is_non_neg(a) || int(self, a))))
        {
            return Some(self.s.m.bin(self.cur, Bin::Mul, a, b));
        }
        None
    }

    /// Emits `v == 0` (including 32-bit denormals): single `fcmp oeq v, 0.0`
    /// on Apple GPUs (`daz`), or bitcast + exponent mask elsewhere.
    pub(super) fn legacy_is_zero(&mut self, v: V) -> V {
        let c = self.cur;
        if self.daz(&[v]) {
            let fzero = self.s.m.f32(0);
            return self.s.m.cmp(c, pred::OEQ, v, fzero);
        }
        let exp = self.s.m.i32(EXP);
        let izero = self.s.m.i32(0);
        let bits = self.as_int(v);
        let e = self.s.m.bin(c, Bin::And, bits, exp);
        self.s.m.cmp(c, pred::EQ, e, izero)
    }

    /// Computes the zero-override predicate for `legacy_mul(a, b)`, skipping
    /// any operand statically known to have a nonzero exponent.
    pub(super) fn legacy_zero_cond(&mut self, a: V, b: V) -> V {
        let known_nz = |v: V| self.known_bits(v).is_some_and(|k| k & EXP != 0);
        match (!known_nz(a), !known_nz(b)) {
            (true, true) => {
                let az = self.legacy_is_zero(a);
                let bz = self.legacy_is_zero(b);
                self.s.m.bin(self.cur, Bin::Or, az, bz)
            }
            (true, false) => self.legacy_is_zero(a),
            (false, true) => self.legacy_is_zero(b),
            (false, false) => self.s.m.bool(false),
        }
    }

    /// Notes Apple GPU arithmetic flush on `f` and applies RDNA2 `omod`
    /// (`*2`, `*4`, `*0.5`). Under `agx_fast_valu` on DAZ hosts, replaces
    /// bitcast `ftz` + exponent masking with `fmul` plus `-0.0 -> +0.0`
    /// canonicalization only when `f` is not already known non-negative.
    pub(super) fn apply_omod_and_flush(&mut self, mut f: V, omod: u8) -> V {
        if self.x.mac.agx_fast_valu && self.daz(&[]) && self.s.m.arith_of_unknowns(f, self.s.t.f32) {
            self.note_flushed(f);
        }
        if omod == 0 {
            return f;
        }
        let factor = [1.0f32, 2.0, 4.0, 0.5][usize::from(omod)];
        let shift: i16 = [0, 1, 2, -1][usize::from(omod)];
        let c = self.cur;
        let fk = self.s.m.f32(factor.to_bits());
        if self.x.mac.dxil_fast_math {
            let lo = self.lower_exp(f).and_then(|e| e.checked_add(shift).filter(|&s| s <= 126));
            let hi = self.upper_exp(f).and_then(|e| e.checked_add(shift).filter(|&s| s <= 126));
            let non_neg = self.is_non_neg(f);
            let r = self.s.m.bin(c, Bin::Mul, f, fk);
            if self.x.mac.agx_fast_valu {
                self.note_exp_bounds(r, lo, hi);
                if non_neg {
                    self.known.non_neg.insert(r);
                }
                self.note_flushed(r);
            }
            return r;
        }
        if self.daz(&[f]) {
            let lo = self.lower_exp(f).and_then(|e| e.checked_add(shift).filter(|&s| s <= 126));
            let hi = self.upper_exp(f).and_then(|e| e.checked_add(shift).filter(|&s| s <= 126));
            let non_neg = self.is_non_neg(f);
            let r = self.s.m.bin(c, Bin::Mul, f, fk);
            // Bit-exact: keep `-0.0 -> +0.0` canonicalization unless `f >= +0.0`.
            let r = if non_neg {
                r
            } else {
                let zero = self.s.m.f32(0);
                let tiny = self.s.m.cmp(c, pred::OEQ, r, zero);
                self.s.m.select(c, tiny, zero, r)
            };
            self.note_exp_bounds(r, lo, hi);
            if non_neg {
                self.known.non_neg.insert(r);
            }
            self.note_flushed(r);
            return r;
        }
        let r = self.ftz(f);
        let r = self.s.m.bin(c, Bin::Mul, r, fk);
        let x = self.as_int(r);
        let (exp, zero) = (self.s.m.i32(EXP), self.s.m.i32(0));
        let e = self.s.m.bin(c, Bin::And, x, exp);
        let tiny = self.s.m.cmp(c, pred::EQ, e, zero);
        let x = self.s.m.select(c, tiny, zero, x);
        f = self.as_float(x);
        self.note_flushed(f);
        f
    }

    /// Guarded float write fast path under `agx_fast_valu`: selects directly in
    /// `f32` when the prior VGPR value is tracked in `self.floats`, keeping the
    /// result in `self.floats` and preserving float properties across chained
    /// predicated writes without `bitcast -> select(i32) -> bitcast` pairs.
    pub(super) fn write_f_guarded(&mut self, inst: &Inst, reg: u8, f: V, guard: Option<V>) -> bool {
        if self.x.mac.agx_fast_valu
            && let Some(g) = guard
            && Self::sdwa_dst(inst).is_none()
            && let Some(new) = inst.write(Reg::V(reg))
            && let Some(o) = inst.read(Reg::V(reg))
            && let Some(&old_f) = self.floats.get(&o)
        {
            let sel_f = self.s.m.select(self.cur, g, f, old_f);
            let sel_i = self.as_int(sel_f);
            self.vals.insert(new, Val::I32(sel_i));
            self.floats.insert(new, sel_f);
            let lo = self.lower_exp(f).zip(self.lower_exp(old_f)).map(|(a, b)| a.max(b));
            let hi = self.upper_exp(f).zip(self.upper_exp(old_f)).map(|(a, b)| a.max(b));
            self.note_exp_bounds(sel_f, lo, hi);
            if self.is_flushed(f) && self.is_flushed(old_f) {
                self.note_flushed(sel_f);
            }
            if self.is_finite(f) && self.is_finite(old_f) {
                self.known.finite.insert(sel_f);
            }
            if self.is_bounded(f) && self.is_bounded(old_f) {
                self.known.bounded.insert(sel_f);
            }
            if self.is_non_neg(f) && self.is_non_neg(old_f) {
                self.known.non_neg.insert(sel_f);
            }
            return true;
        }
        false
    }

    /// NaN predicate for `v_med3_f32`: returns `None` when `agx_fast_valu`
    /// proves all three operands finite, or checks only the non-finite subset.
    pub(super) fn med3_nan_pred(&mut self, a: V, b: V, third: V) -> Option<V> {
        let c = self.cur;
        if !self.x.mac.agx_fast_valu {
            let ab = self.s.m.cmp(c, pred::UNO, a, b);
            let nan3 = self.s.m.cmp(c, pred::UNO, third, third);
            return Some(self.s.m.bin(c, Bin::Or, ab, nan3));
        }
        match (self.is_finite(a), self.is_finite(b), self.is_finite(third)) {
            (true, true, true) => None,
            (true, true, false) => Some(self.s.m.cmp(c, pred::UNO, third, third)),
            (true, false, true) => Some(self.s.m.cmp(c, pred::UNO, b, b)),
            (false, true, true) => Some(self.s.m.cmp(c, pred::UNO, a, a)),
            _ => {
                let ab = self.s.m.cmp(c, pred::UNO, a, b);
                if self.is_finite(third) {
                    Some(ab)
                } else {
                    let nan3 = self.s.m.cmp(c, pred::UNO, third, third);
                    Some(self.s.m.bin(c, Bin::Or, ab, nan3))
                }
            }
        }
    }

    fn max_min_bound_pair(
        &self,
        max: bool,
        a_lo: Option<i16>,
        a_hi: Option<i16>,
        a_fin: bool,
        b_lo: Option<i16>,
        b_hi: Option<i16>,
        b_fin: bool,
    ) -> (Option<i16>, Option<i16>) {
        if max {
            let lo = match (a_lo, b_lo) {
                (Some(la), Some(lb)) => Some(la.min(lb)),
                (Some(la), None) if a_fin => Some(la),
                (None, Some(lb)) if b_fin => Some(lb),
                _ => None,
            };
            let hi = a_hi.zip(b_hi).map(|(ua, ub)| ua.max(ub));
            (lo, hi)
        } else {
            let lo = a_lo.zip(b_lo).map(|(la, lb)| la.max(lb));
            let hi = match (a_hi, b_hi) {
                (Some(ua), Some(ub)) => Some(ua.min(ub)),
                (Some(ua), None) if a_fin => Some(ua),
                (None, Some(ub)) if b_fin => Some(ub),
                _ => None,
            };
            (lo, hi)
        }
    }

    pub(super) fn note_add_sub_bounds(&mut self, r: V, a: V, b: V, is_sub: bool) {
        if !self.x.mac.agx_fast_valu {
            return;
        }
        if let (Some(ea), Some(eb)) = (self.max_exp(a), self.max_exp(b)) {
            let es = ea.max(eb) + 1;
            if es <= 126 {
                self.note_symmetric_exp(r, es);
            }
        } else if self.is_bounded(a) && self.is_bounded(b) {
            self.known.finite.insert(r);
        }
        if !is_sub && self.is_non_neg(a) && self.is_non_neg(b) {
            self.known.non_neg.insert(r);
        }
    }

    pub(super) fn note_mul_bounds(&mut self, r: V, a: V, b: V) {
        if !self.x.mac.agx_fast_valu {
            return;
        }
        if let (Some(ea), Some(eb)) = (self.max_exp(a), self.max_exp(b)) {
            let em = (ea + eb + 1).max(-127);
            if em <= 126 {
                self.note_symmetric_exp(r, em);
            }
        } else if self.is_bounded(a) && self.is_bounded(b) {
            self.known.finite.insert(r);
        }
        if (a == b && self.is_finite(a)) || (self.is_non_neg(a) && self.is_non_neg(b)) {
            self.known.non_neg.insert(r);
        }
    }

    pub(super) fn note_fma_bounds(&mut self, r: V, a: V, b: V, c: V) {
        if !self.x.mac.agx_fast_valu {
            return;
        }
        if let (Some(ea), Some(eb), Some(ec)) = (self.max_exp(a), self.max_exp(b), self.max_exp(c)) {
            let ep = (ea + eb + 1).max(-127);
            let es = ep.max(ec) + 1;
            if ep <= 126 && es <= 126 {
                self.note_symmetric_exp(r, es);
            }
        } else if self.is_bounded(a) && self.is_bounded(b) && self.is_bounded(c) {
            self.known.finite.insert(r);
        }
        if ((a == b && self.is_finite(a)) || (self.is_non_neg(a) && self.is_non_neg(b)))
            && self.is_non_neg(c)
        {
            self.known.non_neg.insert(r);
        }
    }

    pub(super) fn note_max_min_bounds(&mut self, r: V, max: bool, a: V, b: V) {
        if !self.x.mac.agx_fast_valu {
            return;
        }
        if self.is_bounded(a) && self.is_bounded(b) {
            self.known.bounded.insert(r);
            self.known.finite.insert(r);
        } else if self.is_finite(a) && self.is_finite(b) {
            self.known.finite.insert(r);
        }
        let (lo, hi) = self.max_min_bound_pair(
            max,
            self.lower_exp(a),
            self.upper_exp(a),
            self.is_finite(a),
            self.lower_exp(b),
            self.upper_exp(b),
            self.is_finite(b),
        );
        self.note_exp_bounds(r, lo, hi);
        if (self.is_non_neg(a) && self.is_non_neg(b))
            || (max && ((self.is_finite(a) && self.is_non_neg(a)) || (self.is_finite(b) && self.is_non_neg(b))))
        {
            self.known.non_neg.insert(r);
        }
    }

    pub(super) fn note_max_min3_bounds(&mut self, r: V, name: &str, a: V, bb: V, cc: V) {
        if !self.x.mac.agx_fast_valu {
            return;
        }
        if self.is_bounded(a) && self.is_bounded(bb) && self.is_bounded(cc) {
            self.known.bounded.insert(r);
            self.known.finite.insert(r);
        } else if self.is_finite(a) && self.is_finite(bb) && self.is_finite(cc) {
            self.known.finite.insert(r);
        }
        if self.is_non_neg(a) && self.is_non_neg(bb) && self.is_non_neg(cc) {
            self.known.non_neg.insert(r);
        }
        if name == "v_med3_f32" {
            let exps: Vec<i16> = [a, bb, cc].into_iter().filter_map(|v| self.max_exp(v)).collect();
            if exps.len() >= 2 {
                let m = exps.into_iter().max().unwrap_or(0);
                self.note_symmetric_exp(r, m);
            }
            let nn_fin = [a, bb, cc]
                .into_iter()
                .filter(|&v| self.is_finite(v) && self.is_non_neg(v))
                .count();
            if nn_fin >= 2 {
                self.known.non_neg.insert(r);
            }
        } else {
            let max = name == "v_max3_f32";
            let (t_lo, t_hi) = self.max_min_bound_pair(
                max,
                self.lower_exp(a),
                self.upper_exp(a),
                self.is_finite(a),
                self.lower_exp(bb),
                self.upper_exp(bb),
                self.is_finite(bb),
            );
            let t_fin = t_lo.zip(t_hi).is_some() || (self.is_finite(a) && self.is_finite(bb));
            let (lo, hi) = self.max_min_bound_pair(
                max,
                t_lo,
                t_hi,
                t_fin,
                self.lower_exp(cc),
                self.upper_exp(cc),
                self.is_finite(cc),
            );
            self.note_exp_bounds(r, lo, hi);
            if max
                && [a, bb, cc]
                    .into_iter()
                    .any(|v| self.is_finite(v) && self.is_non_neg(v))
            {
                self.known.non_neg.insert(r);
            }
        }
    }

    pub(super) fn note_unary_bounds(&mut self, r: V, op: u32, a: V) {
        if !self.x.mac.agx_fast_valu {
            return;
        }
        match op {
            12 | 13 if self.is_finite(a) => {
                self.note_symmetric_exp(r, 0);
            }
            22 if self.is_finite(a) => {
                self.note_symmetric_exp(r, 0);
                self.known.non_neg.insert(r);
            }
            24 if self.is_non_neg(a) => {
                if let Some(ea) = self.max_exp(a) {
                    self.note_symmetric_exp(r, (ea + 1).div_euclid(2));
                } else if self.is_finite(a) {
                    self.known.finite.insert(r);
                }
                if self.is_finite(a) {
                    self.known.non_neg.insert(r);
                }
            }
            26..=29 => {
                if let Some(ea) = self.max_exp(a) {
                    if ea < 126 {
                        self.note_symmetric_exp(r, ea.max(0));
                    }
                } else if self.is_finite(a) {
                    self.known.finite.insert(r);
                }
                if self.is_non_neg(a) {
                    self.known.non_neg.insert(r);
                }
            }
            _ => {}
        }
    }

    /// [`Lower::med3`] directly through DXIL `FMin`/`FMax` without denormal
    /// bitcast flushes or signed-zero ordering (`Mac::fast_minmax`).
    pub(super) fn med3_fast_minmax(&mut self, a: V, b: V, third: V) -> V {
        let lo = self.binary(36, a, b);
        let hi = self.binary(35, a, b);
        let t = self.binary(36, hi, third);
        let median = self.binary(35, lo, t);
        if self.x.mac.agx_fast_valu && self.is_finite(a) && self.is_finite(b) && self.is_finite(third) {
            return median;
        }
        let least = self.binary(36, lo, third);
        match self.med3_nan_pred(a, b, third) {
            Some(nan) => self.s.m.select(self.cur, nan, least, median),
            None => median,
        }
    }

    /// `a - floor(a)`, which on the hardware never reaches 1.0: where it
    /// would round to it (a tiny negative `a`), the result is `below_one`,
    /// the largest value under 1.0 in the operation's width. Hosts differ
    /// here (some give 1.0). Comparing against a `threshold` distinct from
    /// `below_one` prevents drivers (observed on NVIDIA) from folding
    /// `r > k ? k : r` into `minNum` (`FMNMX`) and swallowing NaN.
    pub(super) fn fract(&mut self, a: V, threshold: f32, below_one: f32) -> V {
        if self.x.mac.dxil_fast_math {
            return self.unary(22, a);
        }
        let c = self.cur;
        let r = self.unary(22, a);
        let limit = self.s.m.f32(threshold.to_bits());
        let k = self.s.m.f32(below_one.to_bits());
        let over = self.s.m.cmp(c, pred::OGE, r, limit);
        self.s.m.select(c, over, k, r)
    }

    /// Sine, or cosine, of an angle in turns, as the hardware takes it.
    pub(super) fn trig_turns(&mut self, x: V, cosine: bool) -> V {
        let c = self.cur;
        if self.x.mac.dxil_fast_math {
            let whole = self.unary(26, x);
            let part = self.s.m.bin(c, Bin::Sub, x, whole);
            let k = self.s.m.f32(TWO_PI.to_bits());
            let angle = self.s.m.bin(c, Bin::Mul, part, k);
            return self.unary(if cosine { 12 } else { 13 }, angle);
        }
        let zero = self.s.m.f32(0);
        let whole = self.unary(26, x);
        let part = self.s.m.bin(c, Bin::Sub, x, whole);
        let is_zero = self.s.m.cmp(c, pred::OEQ, x, zero);
        let part = self.s.m.select(c, is_zero, x, part);
        let k = self.s.m.f32(TWO_PI.to_bits());
        let angle = self.s.m.bin(c, Bin::Mul, part, k);
        let r = self.unary(if cosine { 12 } else { 13 }, angle);
        let at = if cosine { 0.25f32 } else { 0.5 };
        let at = self.s.m.f32(at.to_bits());
        let size = self.unary(6, part);
        let exact = self.s.m.cmp(c, pred::OEQ, size, at);
        let r = self.s.m.select(c, exact, zero, r);
        // The hardware returns NaN for NaN and for infinity, whose reduced
        // part is NaN. Metal's sin and cos give 0 there, so that NaN is
        // passed through here instead of relying on the host.
        let nan = self.s.m.cmp(c, pred::UNO, part, part);
        let r = self.s.m.select(c, nan, part, r);
        if cosine {
            return r;
        }
        // sin(±0) is ±0. Some Metal GPUs (M2) drop the sign through the
        // host's sin or a float select, so a zero input is passed through
        // as integer bits.
        let bits = self.as_int(x);
        let mask = self.s.m.i32(0x7fff_ffff);
        let magnitude = self.s.m.bin(c, Bin::And, bits, mask);
        let zero = self.s.m.i32(0);
        let is_zero = self.s.m.cmp(c, pred::EQ, magnitude, zero);
        let result = self.as_int(r);
        let result = self.s.m.select(c, is_zero, bits, result);
        self.as_float(result)
    }

    /// `a / (2^w - 1)` as float bits, exact to nearest even for `a` in
    /// `0..2^w` (not `0`, which the caller handles as 0), `w` in `2..=16`.
    pub(super) fn norm_quotient(&mut self, a: V, w: u32) -> V {
        if matches!(w, 11 | 12) {
            return self.exact_norm(a, w);
        }
        let c = self.cur;
        let d = (1u64 << w) - 1;
        let (kk, r) = ((1u64 << 32) / d, (1u64 << 32) % d);
        let k = |l: &mut Self, v: u64| l.s.m.i32(v as u32);
        let (one, kv) = (k(self, 1), k(self, kk));
        let mut q = self.s.m.bin(c, Bin::Mul, a, kv);
        if r != 1 {
            let (rv, dv) = (k(self, r), k(self, d));
            let t = self.s.m.bin(c, Bin::Mul, a, rv);
            let more = self.s.m.bin(c, Bin::UDiv, t, dv);
            q = self.s.m.bin(c, Bin::Add, q, more);
        }
        // The bits to drop (1 to 8) from the exponent of `q >> 8`, which
        // converts exactly (fewer than 25 bits); none when `q` fits.
        let k8 = k(self, 8);
        let top = self.s.m.bin(c, Bin::LShr, q, k8);
        let top = self.s.m.cast(c, Cast::UiToFp, top, self.s.t.f32);
        let top = self.as_int(top);
        let k23 = k(self, 23);
        let e = self.s.m.bin(c, Bin::LShr, top, k23);
        let bias = k(self, 127 + 15);
        let shift = self.s.m.bin(c, Bin::Sub, e, bias);
        let (zero, b24) = (k(self, 0), k(self, 1 << 24));
        let fits = self.s.m.cmp(c, pred::IULT, q, b24);
        let shift = self.s.m.select(c, fits, zero, shift);
        // Rounded up when the highest dropped bit is set: `a / d` is never
        // exact, so a dropped half is more than half, never a tie.
        let up = self.s.m.bin(c, Bin::Shl, q, one);
        let up = self.s.m.bin(c, Bin::LShr, up, shift);
        let up = self.s.m.bin(c, Bin::And, up, one);
        let m = self.s.m.bin(c, Bin::LShr, q, shift);
        let m = self.s.m.bin(c, Bin::Add, m, up);
        // At most 2^24: exact as a float, and so its scale by 2^(shift - 32).
        let f = self.s.m.cast(c, Cast::UiToFp, m, self.s.t.f32);
        let b95 = k(self, 127 - 32);
        let scale = self.s.m.bin(c, Bin::Add, shift, b95);
        let scale = self.s.m.bin(c, Bin::Shl, scale, k23);
        let scale = self.as_float(scale);
        let f = self.s.m.bin(c, Bin::Mul, f, scale);
        self.as_int(f)
    }

    /// [`Self::norm_quotient`] in integers only, for any width up to 16.
    fn exact_norm(&mut self, a: V, w: u32) -> V {
        let c = self.cur;
        let d = (1u64 << w) - 1;
        let (kk, r) = ((1u64 << 32) / d, (1u64 << 32) % d);
        let k = |l: &mut Self, v: u64| l.s.m.i32(v as u32);
        let (one, zero, dv, k8) = (k(self, 1), k(self, 0), k(self, d), k(self, 8));
        let kv = k(self, kk);
        let mut q = self.s.m.bin(c, Bin::Mul, a, kv);
        let mut rem = a;
        if r != 1 {
            let rv = k(self, r);
            let t = self.s.m.bin(c, Bin::Mul, a, rv);
            let more = self.s.m.bin(c, Bin::UDiv, t, dv);
            q = self.s.m.bin(c, Bin::Add, q, more);
            rem = self.s.m.bin(c, Bin::URem, t, dv);
        }
        // The exponent's bias less the 32 (or 40) fraction bits of `q`; the
        // shift below is added.
        let mut bias = k(self, 127 + 23 - 32);
        if kk < 1 << 24 {
            // Fewer than 25 bits for the smallest codes: 8 more.
            let t = self.s.m.bin(c, Bin::Shl, rem, k8);
            let more = self.s.m.bin(c, Bin::UDiv, t, dv);
            let rest = self.s.m.bin(c, Bin::URem, t, dv);
            let wide = self.s.m.bin(c, Bin::Shl, q, k8);
            let wide = self.s.m.bin(c, Bin::Or, wide, more);
            let limit = k(self, 1 << 24);
            let small = self.s.m.cmp(c, pred::IULT, q, limit);
            q = self.s.m.select(c, small, wide, q);
            rem = self.s.m.select(c, small, rest, rem);
            let b40 = k(self, 127 + 23 - 40);
            bias = self.s.m.select(c, small, b40, bias);
        }
        // Bits to drop: the bit length less 24, 1 to 8.
        let mut shift = one;
        for bit in 25..32 {
            let at = k(self, 1 << bit);
            let ge = self.s.m.cmp(c, pred::IUGE, q, at);
            let add = self.s.m.select(c, ge, one, zero);
            shift = self.s.m.bin(c, Bin::Add, shift, add);
        }
        let mant = self.s.m.bin(c, Bin::LShr, q, shift);
        let below = self.s.m.bin(c, Bin::Sub, shift, one);
        let half = self.s.m.bin(c, Bin::LShr, q, below);
        let half = self.s.m.bin(c, Bin::And, half, one);
        let low = self.s.m.bin(c, Bin::Shl, one, below);
        let low = self.s.m.bin(c, Bin::Sub, low, one);
        let low = self.s.m.bin(c, Bin::And, q, low);
        let rest = self.s.m.bin(c, Bin::Or, low, rem);
        let sticky = self.s.m.cmp(c, pred::NE, rest, zero);
        let odd = self.s.m.bin(c, Bin::And, mant, one);
        let tie = self.s.m.select(c, sticky, one, odd);
        let up = self.s.m.bin(c, Bin::And, half, tie);
        let mant = self.s.m.bin(c, Bin::Add, mant, up);
        // Rounding up to 2^24 moves to the next exponent.
        let k24 = k(self, 24);
        let carry = self.s.m.bin(c, Bin::LShr, mant, k24);
        let mant = self.s.m.bin(c, Bin::LShr, mant, carry);
        let e = self.s.m.bin(c, Bin::Add, bias, shift);
        let e = self.s.m.bin(c, Bin::Add, e, carry);
        let k23 = k(self, 23);
        let e = self.s.m.bin(c, Bin::Shl, e, k23);
        let fraction = k(self, 0x7F_FFFF);
        let m = self.s.m.bin(c, Bin::And, mant, fraction);
        let bits = self.s.m.bin(c, Bin::Or, e, m);
        let is_zero = self.s.m.cmp(c, pred::EQ, a, zero);
        self.s.m.select(c, is_zero, zero, bits)
    }
}
