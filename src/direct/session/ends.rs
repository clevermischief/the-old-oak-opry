//! When a decoder stops partway through one of a book's files.

/// How far short of a file's stated end its decoder may stop and still have finished it: the
/// lengths a library server gives are not exact.
const SHORT: f64 = 3.0;

/// Where a book is when one of its files' decoders has stopped, having given `gave` seconds.
/// A decoder that gave sound and stopped short of the file's end has lost the file (the
/// library server or the network ended it), not finished it: the book stays where it is and a
/// new decoder reads on from there. Only a decoder with nothing left to give, or one that
/// stopped within `SHORT` of the end, says the file is over.
pub(super) fn after_decoder(position: f64, end: f64, gave: f64) -> f64 {
    if gave > 0.0 && end - position > SHORT { position } else { end }
}

#[cfg(test)]
mod tests {
    use super::{SHORT, after_decoder};

    #[test]
    fn a_decoder_that_stops_short_of_its_files_end_has_not_finished_the_file() {
        // Six and a half minutes into a chapter the decoder lost its file: the book stays there.
        assert_eq!(after_decoder(1463.0, 24749.0, 394.0), 1463.0);
        // A new decoder with nothing left to give says the file is over, whatever its stated length.
        assert_eq!(after_decoder(1463.0, 24749.0, 0.0), 24749.0);
        // The stated length is not exact: a stop just short of it is the end.
        assert_eq!(after_decoder(24749.0 - SHORT, 24749.0, 600.0), 24749.0);
        assert_eq!(after_decoder(24749.0 - SHORT - 0.5, 24749.0, 600.0), 24749.0 - SHORT - 0.5);
    }
}
