use std::io::{BufRead, BufWriter, Seek, Write};

use rustpython_parser::{Parse, ast};

use super::{Result, check_status, run_sql_file, table_export, write_copy_line};

const PENDING: &str = "EXISTS (
    SELECT FROM zulip.django_migrations WHERE app = 'zerver'
    AND name = '0459_remove_invalid_characters_from_user_group_name'
) AND NOT EXISTS (
    SELECT FROM zulip.django_migrations WHERE app = 'zerver'
    AND name <> '0517_resort_edit_history'
    AND (name IN ('0001_squashed_0569', '0501_mark_introduce_zulip_view_modals_as_read')
         OR substring(name FROM '^[0-9]{4}') BETWEEN '0460' AND '0500'
         OR substring(name FROM '^[0-9]{4}') BETWEEN '0502' AND '0575'
         OR substring(name FROM '^[0-9]{4}') BETWEEN '0577' AND '0621'
         OR substring(name FROM '^[0-9]{4}') BETWEEN '0623' AND '0638'
         OR substring(name FROM '^[0-9]{4}') BETWEEN '0640' AND '0822')
)";
const APPLY: &[u8] = include_bytes!("../../../sql/upgrade_zerver_0459_to_0460.sql");

pub(super) fn migrate(database: &str) -> Result<()> {
    let query = format!(
        r"SELECT {PENDING} AS audit_pending \gset
          \if :audit_pending
          SELECT 'pending';
          SELECT json_build_array(id, extra_data) FROM zulip.zerver_realmauditlog
          WHERE starts_with(extra_data, '{{''') AND event_type <> 209
          AND extra_data_json->'inconsistent_old_extra_data' IS NULL ORDER BY id;
          \endif
"
    );
    let mut sql = tempfile::tempfile()?;
    let pending = {
        let mut sql = BufWriter::new(&mut sql);
        sql.write_all(
            b"\\set VERBOSITY terse
LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;
CREATE TEMP TABLE legacy_audit_literals (id bigint PRIMARY KEY, source text, value jsonb) ON COMMIT DROP;
COPY pg_temp.legacy_audit_literals FROM STDIN;
",
        )?;
        let pending = table_export::read_query(database.into(), query.as_bytes(), &[], |reader| {
            let mut rows = reader.lines();
            let Some(marker) = rows.next().transpose()? else {
                return Ok(false);
            };
            if marker != "pending" {
                return Err("Expected the legacy audit migration marker".into());
            }
            for row in rows {
                let (id, source): (i64, String) = serde_json::from_str(&row?)?;
                let value = python_dictionary(&source)
                    .map_err(|_| format!("Invalid legacy audit data for record {id}"))?;
                write!(sql, "{id}\t")?;
                write_copy_line(&mut sql, &source, &value)?;
            }
            Ok(true)
        })?;
        writeln!(sql, "\\.")?;
        writeln!(sql, "SELECT {PENDING} AS audit_pending \\gset")?;
        sql.write_all(b"\\if :audit_pending\n")?;
        sql.write_all(APPLY)?;
        sql.write_all(b"\\endif\n")?;
        sql.flush()?;
        pending
    };
    if !pending {
        return Ok(());
    }
    sql.rewind()?;
    check_status("psql".as_ref(), run_sql_file(database, sql)?)
}

fn python_dictionary(source: &str) -> Result<String> {
    let expression = ast::Expr::parse(source, "legacy audit record")?;
    if !matches!(expression, ast::Expr::Dict(_)) {
        return Err("Expected a legacy audit dictionary".into());
    }
    literal(&expression)
}

fn literal(expression: &ast::Expr) -> Result<String> {
    match expression {
        ast::Expr::Constant(constant) => constant_value(&constant.value, false),
        ast::Expr::UnaryOp(unary) => {
            let ast::Expr::Constant(operand) = unary.operand.as_ref() else {
                return Err("Expected a signed numeric literal".into());
            };
            if !matches!(unary.op, ast::UnaryOp::UAdd | ast::UnaryOp::USub)
                || !matches!(
                    operand.value,
                    ast::Constant::Int(_) | ast::Constant::Float(_)
                )
            {
                return Err("Expected a signed numeric literal".into());
            }
            constant_value(&operand.value, matches!(unary.op, ast::UnaryOp::USub))
        }
        ast::Expr::List(list) => sequence(&list.elts),
        ast::Expr::Tuple(tuple) => sequence(&tuple.elts),
        ast::Expr::Dict(dict) => {
            let entries = dict
                .keys
                .iter()
                .zip(&dict.values)
                .map(|(key, value)| {
                    let key = key.as_ref().ok_or("Missing literal argument")?;
                    let key = match key {
                        ast::Expr::Constant(constant) => match &constant.value {
                            ast::Constant::Str(value) => serde_json::to_string(value)?,
                            _ => serde_json::to_string(&constant_value(&constant.value, false)?)?,
                        },
                        ast::Expr::UnaryOp(_) => serde_json::to_string(&literal(key)?)?,
                        _ => return Err("Expected a literal audit dictionary key".into()),
                    };
                    Ok(format!("{key}:{}", literal(value)?))
                })
                .collect::<Result<Vec<_>>>()?;
            Ok(format!("{{{}}}", entries.join(",")))
        }
        _ => Err("Expected JSON-compatible audit data".into()),
    }
}

fn sequence(items: &[ast::Expr]) -> Result<String> {
    let items = items.iter().map(literal).collect::<Result<Vec<_>>>()?;
    Ok(format!("[{}]", items.join(",")))
}

fn constant_value(value: &ast::Constant, negative: bool) -> Result<String> {
    let prefix = if negative { "-" } else { "" };
    Ok(match value {
        ast::Constant::None => "null".to_owned(),
        ast::Constant::Bool(value) => value.to_string(),
        ast::Constant::Str(value) => serde_json::to_string(value)?,
        ast::Constant::Int(value) => format!("{prefix}{value}"),
        ast::Constant::Float(value) if value.is_finite() => {
            serde_json::to_string(&if negative { -*value } else { *value })?
        }
        _ => return Err("Expected a JSON-compatible audit literal".into()),
    })
}
