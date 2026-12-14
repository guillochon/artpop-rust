//! Approximate Rubin spider scattering for a single exposure or a stack.
//! The Lorentzian tail coefficient and reference wavelength come from the
//! LSST DESC imSim photon-shooting fit (imsim/diffraction_fft.py).
//! We use the fit as a normalized linear transfer function on all sources,
//! without imSim's saturation threshold or continuous intra-visit rotation.

use super::{Instrument, Reference, Variant};
use artpop_core::{
    error::{Error, ErrorCode, Result},
    psf::spikes::Cross,
};
use serde_json::{Value, json};

pub(super) struct Spikes {
    side: usize,
    angles: Vec<f64>,
    hwhm: f64,
    wavelength_nm: f64,
}

impl Spikes {
    pub(super) fn cross(&self) -> Cross<'_> {
        Cross {
            side: self.side,
            angles_deg: &self.angles,
            hwhm: self.hwhm,
        }
    }

    pub(super) fn metadata(&self, retained: f64) -> Value {
        json!({
            "kind":"rubin_spider",
            "radial_profile":"half_cauchy",
            "radial_hwhm_pixels":self.hwhm,
            "wavelength_nm":self.wavelength_nm,
            "first_arm_angles_deg":self.angles,
            "retained_fraction":retained,
            "source_url":"https://github.com/LSSTDESC/imSim/blob/main/imsim/diffraction_fft.py",
            "assumptions":"Four arms per orientation, equal weights, one effective seeing and detector exposure. No saturation or intra-visit rotation."
        })
    }
}

impl Reference {
    pub(super) fn plan_spikes(
        &self,
        seeing_side: usize,
        scale: f64,
        wavelength_nm: f64,
        budget: u64,
    ) -> Result<Option<Spikes>> {
        if self.instrument != Instrument::Rubin || self.diffraction_spikes == Some(false) {
            if self.spike_rotations_deg.is_some() {
                return Err(Error::invalid(
                    "/spike_rotations_deg",
                    "Rotations require Rubin diffraction spikes.",
                ));
            }
            if self.variant != Variant::Native || self.rotation_deg != 0. {
                return Err(Error::invalid(
                    "/variant",
                    "Circular seeing requires native extent and zero rotation.",
                ));
            }
            return Ok(None);
        }
        // Fixed angular extent at different sampling. Never shrink the
        // existing seeing stamp. Tapering discards <0.2% at native scale.
        let radius = (30. / scale).ceil() as usize;
        let native = radius.saturating_mul(2).saturating_add(1).max(seeing_side);
        let side = match (self.variant, self.extended_size_pixels) {
            (Variant::Native, _) => native,
            (Variant::Extended, None) => native.saturating_mul(2).saturating_sub(1),
            (Variant::Extended, Some(n)) if n > native && n <= 2047 && n % 2 == 1 => n,
            _ => {
                return Err(Error::invalid(
                    "/extended_size_pixels",
                    format!(
                        "Choose an odd size larger than the {native}-pixel native stamp, at most 2047."
                    ),
                ));
            }
        };
        if side > 2047 {
            return Err(Error::new(ErrorCode::ResourceLimit, "Rubin diffraction stamp exceeds 2047 pixels. Use a coarser scale or disable diffraction_spikes.").at("/pixel_scale_arcsec"));
        }
        let offsets = self.spike_rotations_deg.as_deref().unwrap_or(&[0.]);
        if !(1..=128).contains(&offsets.len()) {
            return Err(Error::invalid(
                "/spike_rotations_deg",
                "Use 1 to 128 orientations.",
            ));
        }
        let base = 45. + self.rotation_deg.rem_euclid(90.);
        let angles = offsets
            .iter()
            .map(|a| (base + a.rem_euclid(90.)).rem_euclid(90.))
            .collect();
        // For a normalized half-Cauchy, the r^-2 coefficient is 2*hwhm/pi.
        // The fitted radius is in 0.2 arcsec pixels at 577.6 nm.
        let hwhm = 0.0706052627908828
            * std::f64::consts::FRAC_PI_2
            * (0.2 / scale)
            * (wavelength_nm / 577.6);
        let spikes = Spikes {
            side,
            angles,
            hwhm,
            wavelength_nm,
        };
        spikes.cross().check(seeing_side, budget)?;
        Ok(Some(spikes))
    }
}
