//! A display-only projection for the restricted web UI. SQL in a backup is
//! never executed. Only the companies.name field can enter the new data stream.
use crate::archive::{self, Info};
use anyhow::{Context, Result, ensure};
use std::{
    io::{BufRead, BufReader, Read},
    process::Stdio,
};

const COPY: &str =
    "COPY public.companies (id, name, nkey, logo, created_at, updated_at) FROM stdin;";
const MAX_OUTPUT: u64 = 128 << 20;
const MAX_NAMES: usize = 10_000;

// No Debug or Serialize. Do not log this or include it in the rental state.
pub struct CompanyNames(Vec<String>);

impl CompanyNames {
    pub fn read(info: Info) -> Result<Self> {
        let mut child = archive::pg_restore()?
            .args([
                "--data-only",
                "--schema=public",
                "--table=companies",
                "--file=-",
            ])
            .stdin(info.db)
            .stdout(Stdio::piped())
            .spawn()?;
        let result = Self::parse(child.stdout.take().unwrap());
        let status = child.wait()?;
        let names = result?;
        ensure!(status.success(), "could not read the company table");
        ensure!(names.len() > 0, "no company names in this snapshot");
        Ok(names)
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    fn parse(input: impl Read) -> Result<Self> {
        let mut bounded = input.take(MAX_OUTPUT + 1);
        let mut names = Vec::new();
        let mut copying = false;
        let mut complete = false;
        for result in BufReader::new(&mut bounded).lines() {
            let line = result?;
            if !copying {
                if line.starts_with("COPY ") {
                    ensure!(!complete && line == COPY, "unexpected company schema");
                    copying = true;
                }
                continue;
            }
            if line == r"\." {
                complete = true;
                copying = false;
                continue;
            }
            let mut columns = line.split('\t');
            let id = columns.next().unwrap_or_default();
            let field = columns.next().context("missing company name")?;
            ensure!(
                id.parse::<i64>().is_ok() && columns.count() == 4,
                "unexpected company row"
            );
            // Only accept ordinary UTF-8 and escaped literal backslashes.
            // No control characters, COPY escapes or nulls.
            ensure!(
                names.len() < MAX_NAMES
                    && !field.trim().is_empty()
                    && field.len() <= 1024
                    && !field.chars().any(char::is_control)
                    && !field.replace(r"\\", "").contains('\\'),
                "unsupported company name or too many companies"
            );
            names.push(field.replace(r"\\", r"\"));
        }
        ensure!(
            bounded.limit() > 0 && complete && !copying,
            "missing, oversized or incomplete companies table"
        );
        Ok(Self(names))
    }

    // The statements are fixed. Encoding each value as hex keeps even the
    // psql command language and COPY end marker out of the input rows.
    pub fn payload(&self) -> Vec<u8> {
        let mut stmt = String::from(
            "BEGIN;\nCREATE TEMP TABLE preview_names (seq bigserial, encoded text NOT NULL) ON COMMIT DROP;\nCOPY preview_names(encoded) FROM stdin;\n",
        );
        for name in &self.0 {
            stmt.push_str(&hex::encode(name.as_bytes()));
            stmt.push('\n');
        }
        stmt.push_str(r#"\.
LOCK TABLE public.companies IN SHARE ROW EXCLUSIVE MODE;
CREATE TEMP VIEW labels AS SELECT seq, convert_from(decode(encoded, 'hex'), 'UTF8') AS name FROM preview_names;
DO $$
BEGIN
  IF NOT EXISTS (SELECT 1 FROM public.companies) THEN
    INSERT INTO public.companies (name,nkey) SELECT name,'preview-' || seq FROM labels;
  ELSIF EXISTS ((SELECT name FROM public.companies EXCEPT ALL SELECT name FROM labels)
       UNION ALL (SELECT name FROM labels EXCEPT ALL SELECT name FROM public.companies)) THEN
    RAISE EXCEPTION 'refusing to replace the current company view';
  END IF;
END $$;
DROP VIEW labels;
COMMIT;
SELECT count(*) FROM public.companies;
"#);
        stmt.into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sends_only_the_display_name_as_data() {
        let source =
            format!("{COPY}\n1\tA'); DROP DATABASE artex; --\tsecret\tprivate\tthen\tnow\n\\.\n");
        let names = CompanyNames::parse(source.as_bytes()).unwrap();
        let sql = String::from_utf8(names.payload()).unwrap();
        assert_eq!(names.len(), 1);
        assert!(sql.contains(&hex::encode("A'); DROP DATABASE artex; --")));
        assert!(!sql.contains("DROP DATABASE"));
        for s in ["secret", "private"] {
            assert!(!sql.contains(s) && !sql.contains(&hex::encode(s)));
        }
    }

    #[test]
    fn incomplete_or_unexpected_copy_is_rejected() {
        for src in [
            format!("{COPY}\n1\tA\tB\tC\tD\tE\n"),
            format!("{}\n\\.\n", COPY.replace("name", "secret")),
            format!("{COPY}\n1\t\\N\tB\tC\tD\tE\n\\.\n"),
            format!("{COPY}\n1\tA\tB\tC\tD\tE\tF\n\\.\n"),
            format!("{COPY}\n\\.\n{COPY}\n\\.\n"),
        ] {
            assert!(CompanyNames::parse(src.as_bytes()).is_err());
        }
    }
}
