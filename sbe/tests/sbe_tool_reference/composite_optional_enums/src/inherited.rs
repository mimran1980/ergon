#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u16)]
pub enum Inherited {
    Ready = 0x2_u16,
    #[default]
    NullVal = 0xfffe_u16,
}
impl From<u16> for Inherited {
    #[inline]
    fn from(v: u16) -> Self {
        match v {
            0x2_u16 => Self::Ready,
            _ => Self::NullVal,
        }
    }
}
impl From<Inherited> for u16 {
    #[inline]
    fn from(v: Inherited) -> Self {
        match v {
            Inherited::Ready => 0x2_u16,
            Inherited::NullVal => 0xfffe_u16,
        }
    }
}
impl core::str::FromStr for Inherited {
    type Err = ();

    #[inline]
    fn from_str(v: &str) -> core::result::Result<Self, Self::Err> {
        match v {
            "Ready" => Ok(Self::Ready),
            _ => Ok(Self::NullVal),
        }
    }
}
impl core::fmt::Display for Inherited {
    #[inline]
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Ready => write!(f, "Ready"),
            Self::NullVal => write!(f, "NullVal"),
        }
    }
}
