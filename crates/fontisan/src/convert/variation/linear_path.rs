//! TrueType quadratic contours raised to exact cubics whose coordinates are
//! linear combinations of the source point coordinates
//! (`Variation::Conversion::LinearPath` and `CubicVariablePath`).

use super::command::{BlendedNumber, NumCmd, VarCmd};
use super::float::ruby_sum;
use super::geometry::FlattenedGlyph;

/// A coordinate expression: ordered `point index -> coefficient` pairs (Ruby
/// Hash insertion order matters for float summation).
pub(crate) type Expr = Vec<(usize, f64)>;

pub(crate) fn point(index: usize) -> Expr {
    vec![(index, 1.0)]
}

pub(crate) fn midpoint(first: usize, second: usize) -> Expr {
    if first == second {
        point(first)
    } else {
        vec![(first, 0.5), (second, 0.5)]
    }
}

pub(crate) fn add(left: &Expr, right: &Expr) -> Expr {
    let mut result = left.clone();
    for &(index, coefficient) in right {
        let current = result
            .iter()
            .find(|(i, _)| *i == index)
            .map(|(_, v)| *v)
            .unwrap_or(0.0);
        let value = current + coefficient;
        if value == 0.0 {
            result.retain(|(i, _)| *i != index);
        } else if let Some(slot) = result.iter_mut().find(|(i, _)| *i == index) {
            slot.1 = value;
        } else {
            result.push((index, value));
        }
    }
    result
}

pub(crate) fn scale(expression: &Expr, factor: f64) -> Expr {
    if factor == 0.0 {
        return Vec::new();
    }
    expression.iter().map(|(i, v)| (*i, v * factor)).collect()
}

pub(crate) fn evaluate(expression: &Expr, values: &[f64]) -> f64 {
    let terms: Vec<f64> = expression
        .iter()
        .map(|(index, coefficient)| values.get(*index).copied().unwrap_or(0.0) * coefficient)
        .collect();
    ruby_sum(&terms)
}

/// A cubic command with linear coordinate expressions.
#[derive(Clone, Debug)]
pub(crate) enum LinearCmd {
    Move {
        x: Expr,
        y: Expr,
    },
    Line {
        x: Expr,
        y: Expr,
    },
    Curve {
        x1: Expr,
        y1: Expr,
        x2: Expr,
        y2: Expr,
        x: Expr,
        y: Expr,
    },
}

const ONE_THIRD: f64 = 1.0 / 3.0;
const TWO_THIRDS: f64 = 2.0 / 3.0;

fn append_quadratic(
    commands: &mut Vec<LinearCmd>,
    start: &Expr,
    control: &Expr,
    endpoint: &Expr,
) -> Expr {
    let control_first = add(&scale(start, ONE_THIRD), &scale(control, TWO_THIRDS));
    let control_second = add(&scale(endpoint, ONE_THIRD), &scale(control, TWO_THIRDS));
    commands.push(LinearCmd::Curve {
        x1: control_first.clone(),
        y1: control_first,
        x2: control_second.clone(),
        y2: control_second,
        x: endpoint.clone(),
        y: endpoint.clone(),
    });
    endpoint.clone()
}

fn append_on_curve_contour(
    commands: &mut Vec<LinearCmd>,
    indexes: &[usize],
    start_position: usize,
    on_curve: &[bool],
) {
    let mut ordered: Vec<usize> = indexes[start_position..]
        .iter()
        .chain(indexes[..start_position].iter())
        .copied()
        .collect();
    let start = point(ordered.remove(0));
    commands.push(LinearCmd::Move {
        x: start.clone(),
        y: start.clone(),
    });

    let mut current = start.clone();
    let mut pending_control: Option<usize> = None;
    for &index in &ordered {
        if on_curve.get(index).copied().unwrap_or(false) {
            current = if let Some(control) = pending_control.take() {
                append_quadratic(commands, &current, &point(control), &point(index))
            } else {
                let endpoint = point(index);
                commands.push(LinearCmd::Line {
                    x: endpoint.clone(),
                    y: endpoint.clone(),
                });
                endpoint
            };
            pending_control = None;
        } else {
            if let Some(control) = pending_control {
                let mid = midpoint(control, index);
                current = append_quadratic(commands, &current, &point(control), &mid);
            }
            pending_control = Some(index);
        }
    }
    if let Some(control) = pending_control {
        append_quadratic(commands, &current, &point(control), &start);
    }
}

fn append_all_off_curve_contour(commands: &mut Vec<LinearCmd>, indexes: &[usize]) {
    let count = indexes.len();
    let start = midpoint(*indexes.last().unwrap(), indexes[0]);
    commands.push(LinearCmd::Move {
        x: start.clone(),
        y: start.clone(),
    });
    let mut current = start.clone();
    for (position, &index) in indexes.iter().enumerate() {
        let endpoint = if position == count - 1 {
            start.clone()
        } else {
            midpoint(index, indexes[position + 1])
        };
        current = append_quadratic(commands, &current, &point(index), &endpoint);
    }
}

fn append_contour(
    commands: &mut Vec<LinearCmd>,
    first_index: usize,
    last_index: usize,
    on_curve: &[bool],
) {
    if first_index > last_index {
        return;
    }
    let indexes: Vec<usize> = (first_index..=last_index).collect();
    if indexes.len() == 1 {
        let origin = point(indexes[0]);
        commands.push(LinearCmd::Move {
            x: origin.clone(),
            y: origin,
        });
        return;
    }
    match indexes
        .iter()
        .position(|&index| on_curve.get(index).copied().unwrap_or(false))
    {
        None => append_all_off_curve_contour(commands, &indexes),
        Some(start_position) => {
            append_on_curve_contour(commands, &indexes, start_position, on_curve)
        }
    }
}

/// Build cubic commands from TrueType contours.
pub(crate) fn cubic_commands(end_pts: &[usize], on_curve: &[bool]) -> Vec<LinearCmd> {
    let mut commands = Vec::new();
    let mut start_index = 0usize;
    for &last_index in end_pts {
        append_contour(&mut commands, start_index, last_index, on_curve);
        start_index = last_index + 1;
    }
    commands
}

/// Evaluate linear cubic commands at concrete point coordinates.
pub(crate) fn evaluate_commands(
    commands: &[LinearCmd],
    x_values: &[f64],
    y_values: &[f64],
) -> Vec<NumCmd> {
    commands
        .iter()
        .map(|command| match command {
            LinearCmd::Move { x, y } => NumCmd::Move {
                x: evaluate(x, x_values),
                y: evaluate(y, y_values),
            },
            LinearCmd::Line { x, y } => NumCmd::Line {
                x: evaluate(x, x_values),
                y: evaluate(y, y_values),
            },
            LinearCmd::Curve {
                x1,
                y1,
                x2,
                y2,
                x,
                y,
            } => NumCmd::Curve {
                x1: evaluate(x1, x_values),
                y1: evaluate(y1, y_values),
                x2: evaluate(x2, x_values),
                y2: evaluate(y2, y_values),
                x: evaluate(x, x_values),
                y: evaluate(y, y_values),
            },
        })
        .collect()
}

/// A cubic path with blended coordinates (`CubicVariablePath`).
pub(crate) struct CubicVariablePath {
    pub commands: Vec<VarCmd>,
}

impl CubicVariablePath {
    pub fn from_flattened(glyph: &FlattenedGlyph) -> Self {
        let linear = cubic_commands(&glyph.end_pts, &glyph.on_curve);
        let base = evaluate_commands(&linear, &glyph.x, &glyph.y);
        let master_deltas: Vec<Vec<NumCmd>> = (0..glyph.region_count)
            .map(|region| {
                let dx = glyph.delta_x(region);
                let dy = glyph.delta_y(region);
                evaluate_commands(&linear, &dx, &dy)
            })
            .collect();

        let blend = |index: usize, key: &str, base_value: f64| -> BlendedNumber {
            let masters: Vec<f64> = master_deltas
                .iter()
                .map(|commands| base_value + commands[index].get(key))
                .collect();
            BlendedNumber::from_masters(base_value, &masters)
        };

        let commands = base
            .iter()
            .enumerate()
            .map(|(index, command)| match *command {
                NumCmd::Move { x, y } => VarCmd::Move {
                    x: blend(index, "x", x),
                    y: blend(index, "y", y),
                },
                NumCmd::Line { x, y } => VarCmd::Line {
                    x: blend(index, "x", x),
                    y: blend(index, "y", y),
                },
                NumCmd::Curve {
                    x1,
                    y1,
                    x2,
                    y2,
                    x,
                    y,
                } => VarCmd::Curve {
                    x1: blend(index, "x1", x1),
                    y1: blend(index, "y1", y1),
                    x2: blend(index, "x2", x2),
                    y2: blend(index, "y2", y2),
                    x: blend(index, "x", x),
                    y: blend(index, "y", y),
                },
            })
            .collect();
        Self { commands }
    }

    /// Sorted global region indexes with any non-zero delta in this path.
    pub fn used_regions(&self, region_count: usize) -> Vec<usize> {
        let mut used = vec![false; region_count];
        for command in &self.commands {
            for (_, value) in command.coords() {
                for (region, delta) in value.deltas.iter().enumerate() {
                    if region < region_count && *delta != 0 {
                        used[region] = true;
                    }
                }
            }
        }
        used.iter()
            .enumerate()
            .filter_map(|(i, u)| (*u).then_some(i))
            .collect()
    }
}
