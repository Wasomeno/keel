//! Seconds and 128-unit portrait coordinates. Positive y points down.
use super::super::{compute_blink, ease_in_out_cubic};

#[derive(Clone, Copy, Default)]
pub(super) struct Pose {
    pub tilt: f32,
    pub head_y: f32,
    pub breath: f32,
    pub look_x: f32,
    pub look_y: f32,
    pub blink: f32,
    pub brow: f32,
}

// Ease in, hold attention, then release. All beats finish before their clock wraps.
fn beat(t: f32, start: f32, rise: f32, release: f32, fall: f32) -> f32 {
    ease_in_out_cubic((t - start) / rise) - ease_in_out_cubic((t - release) / fall)
}

impl Pose {
    // A signed spring blends from rest towards work (+1) or listening (-1).
    pub(super) fn sample(seconds: f32, seed: f32, response: f32, doctor: bool) -> Self {
        let work = response.max(0.);
        let listen = (-response).max(0.);
        let idle = 1. - work - listen;
        let t = seconds * (0.94 + 0.12 * seed) + seed * 11.;
        let breath = (t * std::f32::consts::TAU / 4.4).sin();
        let rest = t.rem_euclid(11.);
        // Eyes acquire the target before the neck turns. The second look is shorter.
        let glance = beat(rest, 1., 0.13, 2.55, 0.18) - beat(rest, 6.3, 0.12, 7.1, 0.16);
        let turn = beat(rest, 1.12, 0.56, 2.68, 0.69) - 0.72 * beat(rest, 6.44, 0.42, 7.23, 0.55);

        // Read across, pause, then acknowledge. Keelee looks up as he finds an idea.
        let task = t.rem_euclid(4.6);
        let read = beat(task, 0.1, 0.25, 2.52, 0.32);
        let scan = beat(task, 0.2, 0.14, 1.05, 0.15) - beat(task, 1.25, 0.16, 2.38, 0.18);
        let idea = beat(task, 2.6, 0.38, 3.62, 0.55);
        let nod = beat(task, 3.06, 0.21, 3.32, 0.38);
        let interest = beat(rest, 3.2, 0.54, 4.45, 0.72);
        let lift = if doctor { 1.85 } else { 0.85 };
        Self {
            tilt: idle * 3.6 * turn + work * (3.4 * read + scan - 2.4 * idea)
                - listen * (3. + 1.7 * interest),
            head_y: -0.86 * breath + work * (1.65 * read - lift * idea + 2.6 * nod)
                - listen * (0.7 + interest),
            breath,
            look_x: idle * 2.35 * glance - work * 2.1 * scan,
            look_y: -idle * 0.9 * glance + work * (1.65 * read - lift * idea) - listen * 0.6,
            blink: (1. - compute_blink(t, true)) / 0.82,
            brow: idle * turn.abs() + work * 1.5 * idea + listen * (0.6 + interest),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gaze_leads_and_settles_before_the_head() {
        let pose = |t: f32| Pose::sample(t / 0.94, 0., 0., false);
        assert!(pose(1.14).look_x > 2. && pose(1.14).tilt < 0.1);
        assert!(pose(2.75).look_x == 0. && pose(2.75).tilt > 3.);
        assert_eq!(pose(3.5).tilt, 0.);
    }

    #[test]
    fn blinks_reopen_and_work_has_a_distinct_nod() {
        let pose = |t: f32| Pose::sample(t / 0.94, 0., 1., true);
        assert!(pose(2.265).blink > 0.97);
        assert_eq!(pose(2.4).blink, 0.);
        assert!(pose(3.3).head_y > pose(3.).head_y + 2.);
        assert!(Pose::sample(0., 0., -1., false).tilt < -2.);
    }
}
