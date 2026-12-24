#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u16)]
pub enum Route {
    Lit = 0x2_u16,
    #[default]
    NullVal = 0xfffe_u16,
}
impl From<u16> for Route {
    #[inline]
    fn from(v: u16) -> Self {
        match v {
            0x2_u16 => Self::Lit,
            _ => Self::NullVal,
        }
    }
}
impl From<Route> for u16 {
    #[inline]
    fn from(v: Route) -> Self {
        match v {
            Route::Lit => 0x2_u16,
            Route::NullVal => 0xfffe_u16,
        }
    }
}
impl core::str::FromStr for Route {
    type Err = ();

    #[inline]
    fn from_str(v: &str) -> core::result::Result<Self, Self::Err> {
        match v {
            "Lit" => Ok(Self::Lit),
            _ => Ok(Self::NullVal),
        }
    }
}
impl core::fmt::Display for Route {
    #[inline]
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Lit => write!(f, "Lit"),
            Self::NullVal => write!(f, "NullVal"),
        }
    }
}
