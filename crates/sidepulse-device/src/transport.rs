use std::fmt;
use std::time::Duration;

pub trait Clock {
    fn now(&mut self) -> Duration;
    fn sleep(&mut self, time: Duration);
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteError {
    Refused(String),
    Uncertain(String),
}

impl fmt::Display for WriteError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused(reason) | Self::Uncertain(reason) => formatter.write_str(reason),
        }
    }
}

impl std::error::Error for WriteError {}
