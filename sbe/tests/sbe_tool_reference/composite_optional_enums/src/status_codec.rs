use crate::*;

pub use encoder::StatusEncoder;
pub use decoder::StatusDecoder;

pub const ENCODED_LENGTH: usize = 3;

pub mod encoder {
    use super::*;

    #[derive(Debug, Default)]
    pub struct StatusEncoder<P> {
        parent: Option<P>,
        offset: usize,
    }

    impl<'a, P> Writer<'a> for StatusEncoder<P> where P: Writer<'a> + Default {
        #[inline]
        fn get_buf_mut(&mut self) -> &mut WriteBuf<'a> {
            if let Some(parent) = self.parent.as_mut() {
                parent.get_buf_mut()
            } else {
                panic!("parent was None")
            }
        }
    }

    impl<'a, P> StatusEncoder<P> where P: Writer<'a> + Default {
        pub fn wrap(mut self, parent: P, offset: usize) -> Self {
            self.parent = Some(parent);
            self.offset = offset;
            self
        }

        /// parent fns
        #[inline]
        pub fn parent(&mut self) -> SbeResult<P> {
            self.parent.take().ok_or(SbeErr::ParentNotSet)
        }

        /// REQUIRED enum
        #[inline]
        pub fn direct(&mut self, value: direct::Direct) -> &mut Self {
            let offset = self.offset;
            self.get_buf_mut().put_u8_at(offset, value as u8);
            self
        }

        /// optional enum field 'Direct'
        /// - min value: 0
        /// - max value: 254
        /// - null value: 0xff_u8
        /// - characterEncoding: null
        /// - semanticType: null
        /// - encodedOffset: 0
        /// - encodedLength: 1
        /// - version: 0
        /// Set to `None` to encode the field null value.
        #[inline]
        pub fn direct_opt(&mut self, value: Option<direct::Direct>) -> &mut Self {
            match value {
                Some(value) => self.direct(value),
                None => self.direct(direct::Direct::NullVal),
            };
            self
        }

        /// REQUIRED enum
        #[inline]
        pub fn inherited(&mut self, value: inherited::Inherited) -> &mut Self {
            let offset = self.offset + 1;
            self.get_buf_mut().put_u16_at(offset, value as u16);
            self
        }

        /// optional enum field 'Inherited'
        /// - min value: 0
        /// - max value: 65534
        /// - null value: 0xfffe_u16
        /// - characterEncoding: null
        /// - semanticType: null
        /// - encodedOffset: 1
        /// - encodedLength: 2
        /// - version: 0
        /// Set to `None` to encode the field null value.
        #[inline]
        pub fn inherited_opt(&mut self, value: Option<inherited::Inherited>) -> &mut Self {
            match value {
                Some(value) => self.inherited(value),
                None => self.inherited(inherited::Inherited::NullVal),
            };
            self
        }

        /// Set all optional fields to their null values.
        #[inline]
        pub fn nullify_optional_fields(&mut self) -> &mut Self {
            self.direct_opt(None);
            self.inherited_opt(None);
            self
        }

    }
} // end encoder mod

pub mod decoder {
    use super::*;

    #[derive(Debug, Default)]
    pub struct StatusDecoder<P> {
        parent: Option<P>,
        offset: usize,
    }

    impl<'a, P> ActingVersion for StatusDecoder<P> where P: Reader<'a> + ActingVersion + Default {
        #[inline]
        fn acting_version(&self) -> u16 {
            self.parent.as_ref().unwrap().acting_version()
        }
    }

    impl<'a, P> Reader<'a> for StatusDecoder<P> where P: Reader<'a> + Default {
        #[inline]
        fn get_buf(&self) -> &ReadBuf<'a> {
            self.parent.as_ref().expect("parent missing").get_buf()
        }
    }

    impl<'a, P> StatusDecoder<P> where P: Reader<'a> + Default {
        pub fn wrap(mut self, parent: P, offset: usize) -> Self {
            self.parent = Some(parent);
            self.offset = offset;
            self
        }

        #[inline]
        pub fn parent(&mut self) -> SbeResult<P> {
            self.parent.take().ok_or(SbeErr::ParentNotSet)
        }

        /// REQUIRED enum
        #[inline]
        pub fn direct(&self) -> direct::Direct {
            self.get_buf().get_u8_at(self.offset).into()
        }

        /// REQUIRED enum
        #[inline]
        pub fn inherited(&self) -> inherited::Inherited {
            self.get_buf().get_u16_at(self.offset + 1).into()
        }

    }
} // end decoder mod
