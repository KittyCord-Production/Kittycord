use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Debug)]
pub struct PathError {
    what: PathBuf,
    err: io::Error,
}

impl PathError {
    pub fn at(what: &Path) -> impl Fn(io::Error) -> PathError + Copy + '_ {
        move |err| PathError {
            what: what.to_path_buf(),
            err,
        }
    }

    pub fn unless_missing(what: &Path, result: io::Result<()>) -> Result<(), PathError> {
        match result {
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            other => other.map_err(PathError::at(what)),
        }
    }
}

impl fmt::Display for PathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.what.display(), self.err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_error_names_the_path_then_the_error() {
        let err = PathError::at(Path::new("images/2.0.7.distro"))(io::Error::other("the disk is full"));
        assert_eq!(err.to_string(), "images/2.0.7.distro: the disk is full");
    }

    #[test]
    fn only_a_missing_path_is_ignored() {
        let path = Path::new("images/2.0.6");
        assert!(PathError::unless_missing(path, Err(io::ErrorKind::NotFound.into())).is_ok());
        let denied = PathError::unless_missing(path, Err(io::ErrorKind::PermissionDenied.into())).unwrap_err();
        assert_eq!(denied.err.kind(), io::ErrorKind::PermissionDenied);
    }
}
