//! The reverb: a large room, made of noise that dies away.

use std::f32::consts::PI;

use rustfft::{num_complex::Complex32, Fft, FftPlanner};

/// Seconds after which the room is silent again.
pub(crate) const RINGS: f64 = 4.5;
/// How long the sound takes to lose 60 dB.
const FALLS: f32 = 4.2;
/// The room does not answer to the bass, which would only be mud.
const LOWEST: f32 = 170.0;

/// What a room answers to `sent`, as long as it is.
pub(crate) fn room(sent: &[f32], channels: usize, rate: u32) -> Vec<f32> {
    let mut out = vec![0.0; sent.len()];
    let answers: Vec<Vec<f32>> = (0..channels).map(|channel| answer(channel, rate)).collect();
    std::thread::scope(|scope| {
        let heard: Vec<_> = answers
            .iter()
            .enumerate()
            .map(|(channel, answer)| {
                let own: Vec<f32> = sent
                    .iter()
                    .skip(channel)
                    .step_by(channels)
                    .copied()
                    .collect();
                scope.spawn(move || through(&own, answer))
            })
            .collect();
        for (channel, heard) in heard.into_iter().enumerate() {
            let heard = heard.join().expect("the room");
            for (out, sound) in out.iter_mut().skip(channel).step_by(channels).zip(heard) {
                *out = sound;
            }
        }
    });
    out
}

/// What the room does to a single clap, different at each ear.
fn answer(channel: usize, rate: u32) -> Vec<f32> {
    let hz = rate as f32;
    let mut state = 0x2545_f491u32.wrapping_mul(channel as u32 * 2 + 1);
    let mut noise = || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state as f32 / u32::MAX as f32 * 2.0 - 1.0
    };
    let low = 1.0 - (-2.0 * PI * LOWEST / hz).exp();
    let (mut soft, mut deep, mut deeper) = (0.0f32, 0.0f32, 0.0f32);
    let mut answer: Vec<f32> = (0..(RINGS * f64::from(rate)) as usize)
        .map(|index| {
            let time = index as f32 / hz;
            // The walls eat the high sounds first.
            let open = 2_200.0 + 11_000.0 * (-time * 1.6).exp();
            soft += (1.0 - (-2.0 * PI * open / hz).exp()) * (noise() - soft);
            deep += low * (soft - deep);
            let thin = soft - deep;
            deeper += low * (thin - deeper);
            // The walls are far: a moment before anything comes back.
            let comes = ((time - 0.012) / 0.03).clamp(0.0, 1.0);
            let ends = ((RINGS as f32 - time) / 0.5).min(1.0);
            (thin - deeper) * 10f32.powf(-3.0 * time / FALLS) * comes * ends
        })
        .collect();
    let power: f32 = answer.iter().map(|x| x * x).sum();
    let gain = 1.0 / power.max(1e-9).sqrt();
    answer.iter_mut().for_each(|x| *x *= gain);
    answer
}

/// `sound` as `answer` repeats it.
fn through(sound: &[f32], answer: &[f32]) -> Vec<f32> {
    let size = (answer.len() * 2).next_power_of_two();
    let step = size - answer.len();
    let mut planner = FftPlanner::new();
    let (there, back) = (
        planner.plan_fft_forward(size),
        planner.plan_fft_inverse(size),
    );
    let spectrum = |part: &[f32], fft: &dyn Fft<f32>| {
        let mut values: Vec<Complex32> = part.iter().map(|x| Complex32::new(*x, 0.0)).collect();
        values.resize(size, Complex32::default());
        fft.process(&mut values);
        values
    };
    let room = spectrum(answer, there.as_ref());
    let mut out = vec![0.0; sound.len()];
    for (index, part) in sound.chunks(step).enumerate() {
        if part.iter().all(|x| *x == 0.0) {
            continue;
        }
        let mut values = spectrum(part, there.as_ref());
        for (value, room) in values.iter_mut().zip(&room) {
            *value *= room;
        }
        back.process(&mut values);
        for (out, value) in out[index * step..].iter_mut().zip(values) {
            *out += value.re / size as f32;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clap_rings_and_dies_away() {
        let rate = 22_050;
        let mut sent = vec![0.0; rate as usize * 2 * 6];
        let mut state = 5u32;
        for sample in &mut sent[..rate as usize * 2] {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            *sample = (state as f32 / u32::MAX as f32 - 0.5) * 0.5;
        }
        let heard = room(&sent, 2, rate);
        let db = |from: f64| {
            let from = (from * f64::from(rate)) as usize * 2;
            let part = &heard[from..from + 4_000];
            10.0 * (part.iter().map(|x| x * x).sum::<f32>() / 4_000.0)
                .max(1e-12)
                .log10()
        };
        let sound = 10.0f32 * (0.25f32 / 12.0).log10();
        // Not far below the sound itself, then about 14 dB less each second.
        assert!(
            (-9.0..1.0).contains(&(db(1.05) - sound)),
            "{}",
            db(1.05) - sound
        );
        assert!(
            (10.0..20.0).contains(&(db(2.0) - db(3.0))),
            "{}",
            db(2.0) - db(3.0)
        );
        assert!(db(5.7) < -100.0);
        // The two ears do not hear the same.
        let same = heard[rate as usize * 2..]
            .chunks_exact(2)
            .map(|pair| (pair[0] - pair[1]).abs())
            .fold(0.0, f32::max);
        assert!(same > 0.01);
    }
}
