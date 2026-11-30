use super::{LooperIssue, LooperSession, View};
use crate::shared::i18n::tr;
use std::{
    fs::OpenOptions,
    io::{BufWriter, ErrorKind},
    path::Path,
};

fn changed() -> String {
    tr(
        "The loop changed during export. Try again after the edit.",
        "O loop mudou durante a exportação. Tente de novo após a edição.",
    )
    .into()
}

/// Optimistic read ticket; owns only a few numbers. No reader ever pins a
/// take, makes the callback wait or lends a slice of concurrently writable PCM.
struct Ticket<'a> {
    session: &'a LooperSession,
    version: usize,
    view: View,
}

impl<'a> Ticket<'a> {
    fn new(session: &'a LooperSession) -> Result<Self, String> {
        let (version, view) = session.0.try_view().ok_or_else(changed)?;
        if view.status.is_writing() {
            return Err(LooperIssue::Writing.message().into());
        }
        if !view.status.can_export() {
            return Err(LooperIssue::Empty.message().into());
        }
        Ok(Self {
            session,
            version,
            view,
        })
    }

    fn check(&self) -> Result<(), String> {
        if self.session.0.unchanged(self.version) {
            Ok(())
        } else {
            Err(changed())
        }
    }

    fn render(&self, bits: u16) -> Result<Vec<i32>, String> {
        let frames =
            self.view.status.length_samples * if self.view.status.half_speed { 2 } else { 1 };
        let mut samples = Vec::new();
        samples.try_reserve_exact(frames).map_err(|_| {
            tr(
                "Not enough memory to export the loop.",
                "Memória insuficiente para exportar o loop.",
            )
        })?;
        let mut phase = self.view.first_phase();
        for i in 0..frames {
            if i % 1024 == 0 {
                self.check()?;
            }
            samples.push(if bits == 24 {
                // The DI is PCM16, but gains, ramps and half-frame reads are
                // fractional: quantize the actual mix once, not padded PCM16.
                (self.view.wet(&self.session.0, phase) * 256.0)
                    .round()
                    .clamp(-8_388_608.0, 8_388_607.0) as i32
            } else {
                i32::from(self.view.mix(&self.session.0, phase, 0))
            });
            phase = self.view.advance(phase);
        }
        self.check()?;
        Ok(samples)
    }
}

impl LooperSession {
    /// Worker thread only. Export exactly one period from its natural start,
    /// without live input, at the rate captured at Record. PCM24 preserves the
    /// fractional part of the layer mix/fade before the live PCM16 rounding.
    /// Never overwrites an existing path. No changes to transport/playhead.
    pub fn export_wav(&self, path: impl AsRef<Path>, bits: u16) -> Result<(), String> {
        self.export_with(bits, |spec| {
            let file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path.as_ref())
                .map_err(|err| {
                    if err.kind() == ErrorKind::AlreadyExists {
                        tr(
                            "The export file already exists. Choose a new name.",
                            "O arquivo de exportação já existe. Escolha outro nome.",
                        )
                        .to_owned()
                    } else {
                        crate::trf!(
                            "Could not create the loop WAV: {err}",
                            "Não foi possível criar o WAV do loop: {err}"
                        )
                    }
                })?;
            hound::WavWriter::new(BufWriter::new(file), spec).map_err(|e| e.to_string())
        })
    }

    /// Caller owns the new file. The library uses its normal staging writer
    /// so that a failed exclusive open can never claim a foreign file for cleanup.
    pub(crate) fn export_with<W: std::io::Write + std::io::Seek>(
        &self,
        bits: u16,
        open: impl FnOnce(hound::WavSpec) -> Result<hound::WavWriter<W>, String>,
    ) -> Result<(), String> {
        if !matches!(bits, 16 | 24) {
            return Err(tr(
                "Choose 16-bit or 24-bit PCM for loop export.",
                "Escolha PCM de 16 ou 24 bits para exportar o loop.",
            )
            .into());
        }
        let ticket = Ticket::new(self)?;
        // The last generation check seals a private copy before any file is
        // opened. Edits during later disk I/O cannot affect that copy.
        let samples = ticket.render(bits)?;
        let mut wav = open(hound::WavSpec {
            channels: 1,
            sample_rate: ticket.view.status.sample_rate,
            bits_per_sample: bits,
            sample_format: hound::SampleFormat::Int,
        })?;
        let write = || -> Result<(), hound::Error> {
            for x in samples {
                if bits == 16 {
                    wav.write_sample(x as i16)?;
                } else {
                    wav.write_sample(x)?;
                }
            }
            wav.finalize()
        };
        // Never unlink by pathname: another process could have moved our
        // file and installed a different one under the name we created.
        write().map_err(|err| {
            crate::trf!(
                "Could not finish the loop WAV; the new file may be incomplete: {err}",
                "Não foi possível concluir o WAV do loop; o novo arquivo pode estar incompleto: {err}"
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::Rig;
    use super::*;
    use crate::shared::pedals::LooperCommand as Cmd;

    #[test]
    fn stale_ticket_rejects_audio_slot_reuse_and_level_changes() {
        let mut r = Rig::new(1000);
        r.base(&[3, 4, 5]);
        let session = r.session();
        let ticket = Ticket::new(&session).unwrap();
        r.params.levels[0] = 0.5;
        r.send();
        assert_eq!(ticket.render(16), Err(changed()));
        let ticket = Ticket::new(&session).unwrap();
        r.command(Cmd::Clear);
        r.base(&[-60, -70, -80]);
        assert_eq!(ticket.render(16), Err(changed()));
    }
}
