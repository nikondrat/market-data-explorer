//! Каузальная нормализация интенсивности для heatmap глубины (price × time).
//!
//! В реплее «как вживую» масштаб цвета не должен использовать снимки стакана с
//! временем **после** текущего такта: иначе возникает визуальный look-ahead
//! (яркие/тёмные области «подстраиваются» под будущее), что плохо согласуется
//! с честным бэктестом и интерпретацией ликвидности.
//!
//! Строки матрицы — возрастающее время; столбцы — ценовые бины (или фиксированные уровни).

fn sanitize_finite(x: f64) -> f64 {
    if x.is_nan() || x.is_infinite() || x < 0.0 {
        0.0
    } else {
        x
    }
}

/// Для каждой строки `t` и столбца `p`: максимум по всем ячейкам в строках `0..=t`.
/// Сложность O(rows * cols).
pub fn global_running_max_per_time_row(matrix: &[Vec<f64>]) -> Vec<f64> {
    let mut out = Vec::with_capacity(matrix.len());
    let mut run = 0.0_f64;
    for row in matrix {
        let row_max = row.iter().copied().map(sanitize_finite).fold(0.0_f64, f64::max);
        run = run.max(row_max);
        out.push(run);
    }
    out
}

/// Нормализация: `matrix[t][p] / global_running_max[t]`. Диапазон [0, 1] при неотрицательных данных.
pub fn normalize_by_global_running_max(matrix: &[Vec<f64>]) -> Vec<Vec<f64>> {
    let denom_row = global_running_max_per_time_row(matrix);
    matrix
        .iter()
        .enumerate()
        .map(|(t, row)| {
            let d = denom_row.get(t).copied().unwrap_or(0.0).max(1e-15);
            row.iter()
                .map(|&v| (sanitize_finite(v) / d).min(1.0))
                .collect()
        })
        .collect()
}

/// По каждому столбцу: на строке `t` — максимум столбца по строкам `0..=t`.
pub fn column_running_max_over_time(matrix: &[Vec<f64>]) -> Vec<Vec<f64>> {
    if matrix.is_empty() {
        return Vec::new();
    }
    let cols = matrix.iter().map(|r| r.len()).max().unwrap_or(0);
    let mut out: Vec<Vec<f64>> = Vec::with_capacity(matrix.len());
    let mut col_max = vec![0.0_f64; cols];
    for row in matrix {
        for j in 0..cols {
            let v = row.get(j).copied().unwrap_or(0.0);
            col_max[j] = col_max[j].max(sanitize_finite(v));
        }
        out.push(col_max.clone());
    }
    out
}

/// Нормализация по столбцу (ценовой бин): каждая ячейка делится на каузальный максимум своего столбца.
pub fn normalize_by_column_running_max(matrix: &[Vec<f64>]) -> Vec<Vec<f64>> {
    let denom = column_running_max_over_time(matrix);
    matrix
        .iter()
        .enumerate()
        .map(|(t, row)| {
            let drow = denom.get(t).cloned().unwrap_or_default();
            row.iter()
                .enumerate()
                .map(|(j, &v)| {
                    let d = drow.get(j).copied().unwrap_or(0.0).max(1e-15);
                    (sanitize_finite(v) / d).min(1.0)
                })
                .collect()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn global_running_max_is_causal_not_full_window() {
        // Строка 0: макс 1. Если бы нормировали на макс всего окна (10), получили бы 0.1 — утечка из будущего.
        let m = vec![vec![1.0, 0.0], vec![0.0, 10.0]];
        let causal = normalize_by_global_running_max(&m);
        assert!((causal[0][0] - 1.0).abs() < 1e-9, "row0 col0 must be 1.0, got {}", causal[0][0]);
        assert!((causal[0][1] - 0.0).abs() < 1e-9);

        let cheating_denom = 10.0_f64;
        let wrong_first = sanitize_finite(m[0][0]) / cheating_denom;
        assert!(
            (causal[0][0] - wrong_first).abs() > 0.01,
            "causal value must differ from future-leaking scale"
        );
    }

    #[test]
    fn second_row_uses_cumulative_max() {
        let m = vec![vec![2.0], vec![5.0], vec![3.0]];
        let n = normalize_by_global_running_max(&m);
        assert!((n[0][0] - 1.0).abs() < 1e-9);
        assert!((n[1][0] - 1.0).abs() < 1e-9);
        assert!((n[2][0] - 3.0 / 5.0).abs() < 1e-9);
    }

    #[test]
    fn column_running_max_is_causal_per_price_bin() {
        let m = vec![vec![10.0, 1.0], vec![1.0, 100.0]];
        let n = normalize_by_column_running_max(&m);
        assert!((n[0][0] - 1.0).abs() < 1e-9);
        assert!((n[0][1] - 1.0).abs() < 1e-9);
        assert!((n[1][0] - 0.1).abs() < 1e-9);
        assert!((n[1][1] - 1.0).abs() < 1e-9);
    }
}
