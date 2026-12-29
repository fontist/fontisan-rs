//! Converts a CFF2 cubic outline (default plus per-region deltas) into a
//! TrueType quadratic outline under one shared subdivision plan
//! (`Variation::Conversion::Cff2QuadraticBuilder`).

use super::command::{BlendedNumber, NumCmd};
use super::float::ruby_round;

pub(crate) const DEFAULT_TOLERANCE: f64 = 0.5;
const SAMPLE_TS: [f64; 5] = [0.2, 0.4, 0.5, 0.6, 0.8];
const MAX_DEPTH: usize = 8;

#[derive(Clone, Debug)]
pub(crate) struct Outline {
    pub x: Vec<i64>,
    pub y: Vec<i64>,
    pub on_curve: Vec<bool>,
    pub end_pts: Vec<usize>,
    pub x_deltas: Vec<Vec<i64>>,
    pub y_deltas: Vec<Vec<i64>>,
}

type Cubic = [[f64; 2]; 4];
type Active = Vec<(usize, Cubic)>;

#[derive(Clone, Debug)]
struct MasterPoint {
    x: f64,
    y: f64,
    dx: Vec<f64>,
    dy: Vec<f64>,
}

#[derive(Clone, Debug)]
struct StoredPoint {
    x: BlendedNumber,
    y: BlendedNumber,
    on_curve: bool,
}

struct Builder<'a> {
    commands: &'a [NumCmd],
    region_commands: &'a [Option<Vec<NumCmd>>],
    region_count: usize,
    tolerance: f64,
    contours: Vec<Vec<StoredPoint>>,
    current: Option<MasterPoint>,
}

pub(crate) fn build(
    default_commands: &[NumCmd],
    region_commands: &[Option<Vec<NumCmd>>],
    region_count: usize,
    tolerance: f64,
) -> Outline {
    let mut builder = Builder {
        commands: default_commands,
        region_commands,
        region_count,
        tolerance,
        contours: Vec::new(),
        current: None,
    };
    for (index, command) in default_commands.iter().enumerate() {
        match command {
            NumCmd::Move { .. } => builder.start_new_contour(index),
            NumCmd::Line { .. } => builder.append_line(index),
            NumCmd::Curve { .. } => builder.append_curve(index),
        }
    }
    builder.finalize_outline()
}

impl Builder<'_> {
    fn master_point(&self, command_index: usize, x_key: &str, y_key: &str) -> MasterPoint {
        let command = &self.commands[command_index];
        let mut dx = vec![0.0; self.region_count];
        let mut dy = vec![0.0; self.region_count];
        for (region, commands) in self.region_commands.iter().enumerate() {
            let Some(commands) = commands else {
                continue;
            };
            let Some(delta_command) = commands.get(command_index) else {
                continue;
            };
            dx[region] = delta_command.get(x_key);
            dy[region] = delta_command.get(y_key);
        }
        MasterPoint {
            x: command.get(x_key),
            y: command.get(y_key),
            dx,
            dy,
        }
    }

    fn start_new_contour(&mut self, index: usize) {
        let point = self.master_point(index, "x", "y");
        let stored = self.store_point(&point, true);
        self.current = Some(point);
        self.contours.push(vec![stored]);
    }

    fn append_line(&mut self, index: usize) {
        let point = self.master_point(index, "x", "y");
        let stored = self.store_point(&point, true);
        self.current = Some(point);
        if let Some(contour) = self.contours.last_mut() {
            contour.push(stored);
        }
    }

    fn append_curve(&mut self, index: usize) {
        let Some(p0) = self.current.clone() else {
            return;
        };
        let p1 = self.master_point(index, "x1", "y1");
        let p2 = self.master_point(index, "x2", "y2");
        let p3 = self.master_point(index, "x", "y");

        let default_cubic: Cubic = [vector(&p0), vector(&p1), vector(&p2), vector(&p3)];
        let active = self.active_delta_cubics([&p0, &p1, &p2, &p3]);
        let leaves = self.subdivide(&default_cubic, &active, 0);
        for (leaf_default, leaf_active) in leaves {
            self.append_quadratic_leaf(&leaf_default, &leaf_active);
        }
        self.current = Some(p3);
    }

    fn append_quadratic_leaf(&mut self, cubic: &Cubic, active: &Active) {
        let (control_x, control_y) = quadratic_control(cubic);
        let control_deltas: Vec<(usize, f64, f64)> = active
            .iter()
            .map(|(region, delta_cubic)| {
                let (dx, dy) = quadratic_control(delta_cubic);
                (*region, dx, dy)
            })
            .collect();
        let control = blended_point(self.region_count, control_x, control_y, &control_deltas);
        let end_x = cubic[3][0];
        let end_y = cubic[3][1];
        let end_deltas: Vec<(usize, f64, f64)> = active
            .iter()
            .map(|(region, delta_cubic)| (*region, delta_cubic[3][0], delta_cubic[3][1]))
            .collect();
        let endpoint = blended_point(self.region_count, end_x, end_y, &end_deltas);
        let control_stored = self.store_point(&control, false);
        let endpoint_stored = self.store_point(&endpoint, true);
        if let Some(contour) = self.contours.last_mut() {
            contour.push(control_stored);
            contour.push(endpoint_stored);
        }
    }

    fn active_delta_cubics(&self, points: [&MasterPoint; 4]) -> Active {
        let mut result = Vec::new();
        for region in 0..self.region_count {
            let mut deltas: Cubic = [[0.0; 2]; 4];
            let mut any = false;
            for (i, point) in points.iter().enumerate() {
                let dx = point.dx.get(region).copied().unwrap_or(0.0);
                let dy = point.dy.get(region).copied().unwrap_or(0.0);
                if dx != 0.0 || dy != 0.0 {
                    any = true;
                }
                deltas[i] = [dx, dy];
            }
            if any {
                result.push((region, deltas));
            }
        }
        result
    }

    fn subdivide(
        &self,
        default_cubic: &Cubic,
        active: &Active,
        depth: usize,
    ) -> Vec<(Cubic, Active)> {
        let mut error = cubic_error(default_cubic);
        if error != 0.0 {
            for (_, delta_cubic) in active {
                let master = add_cubic(default_cubic, delta_cubic);
                let master_error = cubic_error(&master);
                if master_error > error {
                    error = master_error;
                }
            }
        }
        if error <= self.tolerance || depth >= MAX_DEPTH {
            return vec![(*default_cubic, active.clone())];
        }
        let (left, right) = split_cubic(default_cubic);
        let mut deltas_left = Vec::with_capacity(active.len());
        let mut deltas_right = Vec::with_capacity(active.len());
        for (region, delta_cubic) in active {
            let (delta_left, delta_right) = split_cubic(delta_cubic);
            deltas_left.push((*region, delta_left));
            deltas_right.push((*region, delta_right));
        }
        let mut out = self.subdivide(&left, &deltas_left, depth + 1);
        out.extend(self.subdivide(&right, &deltas_right, depth + 1));
        out
    }

    /// Store a point with rounded base and per-region deltas
    /// (`round(base + delta) - round(base)`).
    fn store_point(&self, point: &MasterPoint, on_curve: bool) -> StoredPoint {
        let base_x = ruby_round(point.x);
        let base_y = ruby_round(point.y);
        let x_deltas = (0..self.region_count)
            .map(|region| {
                ruby_round(point.x + point.dx.get(region).copied().unwrap_or(0.0)) - base_x
            })
            .collect();
        let y_deltas = (0..self.region_count)
            .map(|region| {
                ruby_round(point.y + point.dy.get(region).copied().unwrap_or(0.0)) - base_y
            })
            .collect();
        StoredPoint {
            x: BlendedNumber::new(base_x, x_deltas),
            y: BlendedNumber::new(base_y, y_deltas),
            on_curve,
        }
    }

    fn finalize_outline(&self) -> Outline {
        let mut xs = Vec::new();
        let mut ys = Vec::new();
        let mut on_curve = Vec::new();
        let mut end_pts = Vec::new();
        let mut x_deltas: Vec<Vec<i64>> = vec![Vec::new(); self.region_count];
        let mut y_deltas: Vec<Vec<i64>> = vec![Vec::new(); self.region_count];

        for contour in &self.contours {
            if contour.is_empty() {
                continue;
            }
            let mut points = contour.clone();
            if points.len() > 1
                && duplicate_closing_point(points.first().unwrap(), points.last().unwrap())
            {
                points.pop();
            }
            for point in points {
                xs.push(point.x.base);
                ys.push(point.y.base);
                on_curve.push(point.on_curve);
                for region in 0..self.region_count {
                    x_deltas[region].push(point.x.deltas[region]);
                    y_deltas[region].push(point.y.deltas[region]);
                }
            }
            end_pts.push(xs.len() - 1);
        }

        Outline {
            x: xs,
            y: ys,
            on_curve,
            end_pts,
            x_deltas,
            y_deltas,
        }
    }
}

fn duplicate_closing_point(first: &StoredPoint, last: &StoredPoint) -> bool {
    last.on_curve && first.x == last.x && first.y == last.y
}

fn vector(point: &MasterPoint) -> [f64; 2] {
    [point.x, point.y]
}

fn blended_point(
    region_count: usize,
    x: f64,
    y: f64,
    active_deltas: &[(usize, f64, f64)],
) -> MasterPoint {
    let mut dx = vec![0.0; region_count];
    let mut dy = vec![0.0; region_count];
    for &(region, delta_x, delta_y) in active_deltas {
        if region < region_count {
            dx[region] = delta_x;
            dy[region] = delta_y;
        }
    }
    MasterPoint { x, y, dx, dy }
}

fn quadratic_control(cubic: &Cubic) -> (f64, f64) {
    (
        (0.75 * (cubic[1][0] + cubic[2][0])) - (0.25 * (cubic[0][0] + cubic[3][0])),
        (0.75 * (cubic[1][1] + cubic[2][1])) - (0.25 * (cubic[0][1] + cubic[3][1])),
    )
}

fn cubic_error(cubic: &Cubic) -> f64 {
    let (qx, qy) = quadratic_control(cubic);
    let (p0x, p0y) = (cubic[0][0], cubic[0][1]);
    let (p3x, p3y) = (cubic[3][0], cubic[3][1]);
    let mut max_error = 0.0f64;
    for &t in &SAMPLE_TS {
        let mt = 1.0 - t;
        let b0 = mt * mt * mt;
        let b1 = 3.0 * mt * mt * t;
        let b2 = 3.0 * mt * t * t;
        let b3 = t * t * t;
        let cx = (b0 * p0x) + (b1 * cubic[1][0]) + (b2 * cubic[2][0]) + (b3 * p3x);
        let cy = (b0 * p0y) + (b1 * cubic[1][1]) + (b2 * cubic[2][1]) + (b3 * p3y);
        let qx_at = (mt * mt * p0x) + (2.0 * mt * t * qx) + (t * t * p3x);
        let qy_at = (mt * mt * p0y) + (2.0 * mt * t * qy) + (t * t * p3y);
        let distance = (((cx - qx_at) * (cx - qx_at)) + ((cy - qy_at) * (cy - qy_at))).sqrt();
        if distance > max_error {
            max_error = distance;
        }
    }
    max_error
}

fn midpoint_point(first: [f64; 2], second: [f64; 2]) -> [f64; 2] {
    [(first[0] + second[0]) * 0.5, (first[1] + second[1]) * 0.5]
}

fn split_cubic(cubic: &Cubic) -> (Cubic, Cubic) {
    let (p0, p1, p2, p3) = (cubic[0], cubic[1], cubic[2], cubic[3]);
    let q0 = midpoint_point(p0, p1);
    let q1 = midpoint_point(p1, p2);
    let q2 = midpoint_point(p2, p3);
    let r0 = midpoint_point(q0, q1);
    let r1 = midpoint_point(q1, q2);
    let s = midpoint_point(r0, r1);
    ([p0, q0, r0, s], [s, r1, q2, p3])
}

fn add_cubic(default: &Cubic, delta: &Cubic) -> Cubic {
    let mut out = [[0.0; 2]; 4];
    for i in 0..4 {
        out[i] = [default[i][0] + delta[i][0], default[i][1] + delta[i][1]];
    }
    out
}
