//! Usage totals with exact integral checks.

use super::value::{get, go_int64, nullish, num_val};
use crate::json::value::Value;

/// Exact trunc check, as the original `f == f.trunc()`:
/// `total_cmp` is bit-exact, so `-0` (truncs to `-0`) and
/// `+-inf` (truncs to itself) stay integral; `NaN` is excluded
/// explicitly because total order would equate it with itself
/// where `==` did not.
pub(crate) fn integral_exact(f: f64) -> bool {
    !f.is_nan() && f.total_cmp(&f.trunc()).is_eq()
}

pub(super) fn usage_total(usage: &Value, in_tok: &Value, out_tok: &Value) -> Value {
    let total = get(usage, "total_tokens");
    if !nullish(&total) {
        return total;
    }
    let sum = num_val(in_tok) + num_val(out_tok);
    if integral_exact(sum) {
        Value::from(go_int64(sum))
    } else {
        Value::float_js(sum)
    }
}
