//! The Rust port of `speech/utils/`.

#![forbid(unsafe_code)]

use ndarray::{Array2, Array3};
use serde_json::{Value, json};

fn py_err(kind: &str, message: &str) -> String {
    format!("{kind}: {message}")
}

fn parse_3d_f64(v: &Value) -> Result<Array3<f64>, String> {
    let batch = v
        .as_array()
        .ok_or_else(|| py_err("AttributeError", "log_probs must be a 3D array"))?;
    let b = batch.len();
    if b == 0 {
        return Err(py_err("ValueError", "empty batch"));
    }
    let t = batch[0]
        .as_array()
        .ok_or_else(|| py_err("ValueError", "expected 2D inside batch"))?
        .len();
    if t == 0 {
        return Err(py_err("ValueError", "empty time dimension"));
    }
    let c = batch[0][0]
        .as_array()
        .ok_or_else(|| py_err("ValueError", "expected 3D inside batch"))?
        .len();
    let mut flat = Vec::with_capacity(b * t * c);
    for row in batch {
        let rows_t = row
            .as_array()
            .filter(|r| r.len() == t)
            .ok_or_else(|| py_err("ValueError", "inconsistent time dimension"))?;
        for col in rows_t {
            let classes = col
                .as_array()
                .filter(|r| r.len() == c)
                .ok_or_else(|| py_err("ValueError", "inconsistent class dimension"))?;
            for item in classes {
                let x = item
                    .as_f64()
                    .ok_or_else(|| py_err("TypeError", "log_probs must contain floats"))?;
                flat.push(x);
            }
        }
    }
    Array3::from_shape_vec((b, t, c), flat).map_err(|e| py_err("ValueError", &e.to_string()))
}

fn parse_2d_i64(v: &Value) -> Result<Array2<i64>, String> {
    let rows = v
        .as_array()
        .ok_or_else(|| py_err("TypeError", "targets must be a 2D array"))?;
    let b = rows.len();
    let l = rows
        .first()
        .and_then(Value::as_array)
        .ok_or_else(|| py_err("ValueError", "targets must be non-empty 2D array"))?
        .len();
    let mut flat = Vec::with_capacity(b * l);
    for row in rows {
        let cols = row
            .as_array()
            .filter(|r| r.len() == l)
            .ok_or_else(|| py_err("ValueError", "inconsistent targets row length"))?;
        for item in cols {
            let n = item
                .as_i64()
                .ok_or_else(|| py_err("TypeError", "targets must contain integers"))?;
            flat.push(n);
        }
    }
    Array2::from_shape_vec((b, l), flat).map_err(|e| py_err("ValueError", &e.to_string()))
}

fn parse_1d_i64(v: &Value, expected_len: usize, name: &str) -> Result<Vec<i64>, String> {
    let items = v
        .as_array()
        .ok_or_else(|| py_err("TypeError", &format!("{name} must be a 1D array")))?;
    if items.len() != expected_len {
        return Err(py_err("ValueError", &format!("{name} batch mismatch")));
    }
    items
        .iter()
        .map(|x| {
            x.as_i64()
                .ok_or_else(|| py_err("TypeError", &format!("{name} must contain integers")))
        })
        .collect()
}

/// Pure-Rust `ndarray` port of `ctc_forced_align` (`speech/utils/ctc_alignment.py:4`).
pub fn align_ctc(
    log_probs: &Array3<f64>,
    targets: &mut Array2<i64>,
    input_lengths: &[i64],
    target_lengths: &[i64],
    blank: i64,
    ignore_id: i64,
) -> Result<Array2<i64>, String> {
    let (batch_size, input_time_size, num_classes) = log_probs.dim();
    let target_seq_len = targets.dim().1;
    if targets.dim().0 != batch_size
        || input_lengths.len() != batch_size
        || target_lengths.len() != batch_size
    {
        return Err(py_err("ValueError", "batch dimension mismatch"));
    }
    for cell in targets.iter_mut() {
        if *cell == ignore_id {
            *cell = blank;
        }
    }
    if input_time_size == 0 || target_seq_len == 0 {
        return Err(py_err("ValueError", "zero time or target length"));
    }

    let blank_usize = usize::try_from(blank)
        .ok()
        .filter(|&b| b < num_classes)
        .ok_or_else(|| py_err("IndexError", "blank index out of range"))?;

    let state_len = 2 * target_seq_len + 1;
    let padding_num = 2usize;
    let padded_t = padding_num + state_len;
    let mut alignments = Array2::<i64>::zeros((batch_size, input_time_size));

    for b in 0..batch_size {
        let mut expanded = vec![blank; state_len];
        for i in 0..target_seq_len {
            expanded[2 * i + 1] = targets[(b, i)];
        }
        let mut diff_labels = vec![false; state_len];
        for s in 2..state_len {
            diff_labels[s] = expanded[s] != expanded[s - 2];
        }

        let mut best_score = vec![f64::NEG_INFINITY; padded_t];
        best_score[padding_num] = log_probs[(b, 0, blank_usize)];
        let first_sym = usize::try_from(expanded[1])
            .ok()
            .filter(|&c| c < num_classes)
            .ok_or_else(|| py_err("IndexError", "target index out of range"))?;
        best_score[padding_num + 1] = log_probs[(b, 0, first_sym)];

        let mut backpointers = Array2::<usize>::zeros((input_time_size, padded_t));
        for t in 1..input_time_size {
            let mut next_score = vec![f64::NEG_INFINITY; padded_t];
            for s in 0..state_len {
                let j = padding_num + s;
                let c0 = best_score[j];
                let c1 = best_score[j - 1];
                let c2 = if diff_labels[s] {
                    best_score[j - 2]
                } else {
                    f64::NEG_INFINITY
                };
                // PyTorch max(dim=0) picks smallest index on tie (0 -> 1 -> 2).
                let (max_idx, max_val) = if c0 >= c1 && c0 >= c2 {
                    (0usize, c0)
                } else if c1 >= c2 {
                    (1usize, c1)
                } else {
                    (2usize, c2)
                };
                let sym = usize::try_from(expanded[s])
                    .ok()
                    .filter(|&c| c < num_classes)
                    .ok_or_else(|| py_err("IndexError", "target index out of range"))?;
                next_score[j] = log_probs[(b, t, sym)] + max_val;
                backpointers[(t, j)] = max_idx;
            }
            best_score = next_score;
        }

        let tl = usize::try_from(target_lengths[b])
            .map_err(|_| py_err("ValueError", "negative target length"))?;
        let il = usize::try_from(input_lengths[b])
            .ok()
            .filter(|&v| v >= 1 && v <= input_time_size)
            .ok_or_else(|| py_err("IndexError", "input_length out of range"))?;
        let l1_idx = padding_num + tl * 2 - 1;
        let l2_idx = padding_num + tl * 2;
        if l2_idx >= padded_t {
            return Err(py_err("IndexError", "target_length out of range"));
        }
        let end_choice = usize::from(best_score[l2_idx] > best_score[l1_idx]);
        let mut path = vec![0usize; input_time_size];
        path[il - 1] = l1_idx + end_choice;

        for t in (1..input_time_size).rev() {
            let target_idx = path[t];
            let prev_max_idx = backpointers[(t, target_idx)];
            path[t - 1] += target_idx.saturating_sub(prev_max_idx);
        }

        for t in 0..input_time_size {
            let exp_idx = path[t].saturating_sub(padding_num);
            alignments[(b, t)] = expanded[exp_idx];
        }
    }
    Ok(alignments)
}

/// Port of `ctc_forced_align` (`speech/utils/ctc_alignment.py:4`).
pub fn ctc_forced_align(
    log_probs: Value,
    targets: &mut Value,
    input_lengths: Value,
    target_lengths: Value,
    blank: i64,
    ignore_id: i64,
) -> Result<Value, String> {
    let lp = parse_3d_f64(&log_probs)?;
    let mut tgt = parse_2d_i64(targets)?;
    let b = lp.dim().0;
    let in_len = parse_1d_i64(&input_lengths, b, "input_lengths")?;
    let tgt_len = parse_1d_i64(&target_lengths, b, "target_lengths")?;
    let alignments = align_ctc(&lp, &mut tgt, &in_len, &tgt_len, blank, ignore_id)?;

    let mut mutated_rows = Vec::with_capacity(tgt.dim().0);
    for row in tgt.rows() {
        mutated_rows.push(Value::Array(row.iter().map(|&x| Value::from(x)).collect()));
    }
    *targets = Value::Array(mutated_rows);

    let out_rows: Vec<Value> = alignments
        .rows()
        .into_iter()
        .map(|row| Value::Array(row.iter().map(|&x| Value::from(x)).collect()))
        .collect();
    Ok(json!(out_rows))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ndarray::arr3;

    #[test]
    fn matches_pytorch_batch_and_ignore_id() {
        let lp = arr3(&[
            [
                [-0.1, -2.0, -3.0],
                [-2.0, -0.1, -3.0],
                [-0.1, -2.0, -3.0],
                [-3.0, -2.0, -0.1],
                [-0.1, -3.0, -3.0],
            ],
            [
                [-1.0, -1.0, -1.0],
                [-1.0, -1.0, -1.0],
                [-1.0, -1.0, -1.0],
                [-1.0, -1.0, -1.0],
                [-1.0, -1.0, -1.0],
            ],
        ]);
        let mut targets = Array2::from_shape_vec((2, 2), vec![1, 2, 1, -1]).expect("shape");
        let out = align_ctc(&lp, &mut targets, &[5, 3], &[2, 1], 0, -1).expect("align ok");
        assert_eq!(
            targets,
            Array2::from_shape_vec((2, 2), vec![1, 2, 1, 0]).expect("s")
        );
        assert_eq!(
            out,
            Array2::from_shape_vec((2, 5), vec![0, 1, 0, 2, 0, 1, 1, 1, 0, 0]).expect("s")
        );
    }

    #[test]
    fn matches_pytorch_repeated_target_label() {
        let lp = arr3(&[[
            [-0.2, -1.5],
            [-1.5, -0.2],
            [-0.2, -1.5],
            [-1.5, -0.2],
            [-0.2, -1.5],
        ]]);
        let mut targets = Array2::from_shape_vec((1, 2), vec![1, 1]).expect("shape");
        let out = align_ctc(&lp, &mut targets, &[5], &[2], 0, -1).expect("align ok");
        assert_eq!(
            out,
            Array2::from_shape_vec((1, 5), vec![0, 1, 0, 1, 0]).expect("s")
        );
    }
}
