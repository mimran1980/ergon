#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum Direct {
    Open = 0x1_u8,
    #[default]
    NullVal = 0xff_u8,
}
impl From<u8> for Direct {
    #[inline]
    fn from(v: u8) -> Self {
        match v {
            0x1_u8 => Self::Open,
            _ => Self::NullVal,
        }
    }
}
impl From<Direct> for u8 {
    #[inline]
    fn from(v: Direct) -> Self {
        match v {
            Direct::Open => 0x1_u8,
            Direct::NullVal => 0xff_u8,
        }
    }
}
impl core::str::FromStr for Direct {
    type Err = ();

    #[inline]
    fn from_str(v: &str) -> core::result::Result<Self, Self::Err> {
        match v {
            "Open" => Ok(Self::Open),
            _ => Ok(Self::NullVal),
        }
    }
}
impl core::fmt::Display for Direct {
    #[inline]
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Open => write!(f, "Open"),
            Self::NullVal => write!(f, "NullVal"),
        }
    }
}
