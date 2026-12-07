//! [`super::CommandKind::SetTime`] and
//! [`super::CommandKind::SetDayLength`]: the only changes to the time of
//! day; and [`super::CommandKind::SetWeather`], the only change to the
//! weather; and [`super::CommandKind::SetSea`], the only change to the
//! sea.

use super::{CommandError, CommandKind, CommandOutcome};
use crate::wind::{Weather, WeatherCommand};
use crate::world::World;

impl World {
    /// Apply a time command at the current step and return the cycle
    /// from now on (other kinds leave the clock alone).
    pub(crate) fn apply_time(&mut self, kind: &CommandKind) -> crate::clock::DayCycle {
        let step = self.clock.step;
        match kind {
            CommandKind::SetTime { hour } => self.clock.day.set_phase(step, *hour),
            CommandKind::SetDayLength { seconds } => self.clock.day.set_day_length(step, *seconds),
            _ => {}
        }
        self.clock.day
    }

    /// Apply a weather command at the current step: it blends from the
    /// wind of this step.
    pub(crate) fn apply_weather(
        &mut self,
        c: &WeatherCommand,
    ) -> Result<CommandOutcome, CommandError> {
        if !c.is_valid() {
            return Err(CommandError::Invalid(
                "weather: seconds or ramp out of range",
            ));
        }
        let step = self.clock.step;
        self.wind.weather = Weather::new(c, step, self.wind.storm(step));
        Ok(CommandOutcome::Weather)
    }

    /// Apply a sea command: the settings from this step on.
    pub(crate) fn apply_sea(
        &mut self,
        s: &crate::sea::SeaSettings,
    ) -> Result<CommandOutcome, CommandError> {
        if s.check().is_err() {
            return Err(CommandError::Invalid("sea: a setting is out of range"));
        }
        self.sea = *s;
        Ok(CommandOutcome::Sea)
    }
}
