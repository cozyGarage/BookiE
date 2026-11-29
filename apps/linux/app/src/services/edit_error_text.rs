use bookie_app_services::set_cells::SetCellsError;
use bookie_app_services::value_input::ValueInputError;

pub fn value_input_message(error: &ValueInputError) -> String {
    use ValueInputError as Error;
    match error.clone() {
        Error::FieldRequired => crate::i18n::tr!("Field is required"),
        Error::InvalidEnumMetadata => crate::i18n::tr!("Could not safely read ENUM or SET members"),
        Error::UndeclaredEnumMember => crate::i18n::tr!("Value is not a declared ENUM or SET member"),
        Error::InvalidBoolean => crate::i18n::tr!("Invalid boolean. Use true/false, yes/no, or 1/0."),
        Error::InvalidBitString => crate::i18n::tr!("Invalid bit string. Use only 0 and 1."),
        Error::InvalidInteger => crate::i18n::tr!("Invalid integer"),
        Error::InvalidNumber => crate::i18n::tr!("Invalid number"),
        Error::InvalidDecimal => crate::i18n::tr!("Invalid decimal"),
        Error::InvalidUuid => crate::i18n::tr!("Invalid UUID. Expected 8-4-4-4-12 hex digits."),
        Error::InvalidJson(error) => crate::i18n::tr!("Invalid JSON: {error}").replace("{error}", &error),
        Error::InvalidTimestamp => {
            crate::i18n::tr!("Invalid timestamp. Use ISO 8601, e.g. 2024-01-15T14:30:00Z.")
        }
        Error::InvalidTimestampWithTimeZone => crate::i18n::tr!("Invalid timestamp with time zone."),
        Error::InvalidDateTime => crate::i18n::tr!("Invalid datetime. Use YYYY-MM-DD HH:MM:SS."),
        Error::InvalidDateAndTime => crate::i18n::tr!("Invalid date and time."),
        Error::InvalidDate => crate::i18n::tr!("Invalid date. Use YYYY-MM-DD."),
        Error::InvalidTime => crate::i18n::tr!("Invalid time. Use HH:MM:SS."),
        Error::InvalidSqlServerDateTimeOffsetColumnScale => {
            crate::i18n::tr!("Invalid SQL Server datetimeoffset column scale")
        }
        Error::InvalidSqlServerDateTimeOffset => crate::i18n::tr!("Invalid SQL Server datetimeoffset"),
        Error::SqlServerDateTimeOffsetOutOfRange => {
            crate::i18n::tr!("SQL Server datetimeoffset value exceeds the column precision or offset range")
        }
        Error::MySqlSpatialValueNotEditable => {
            crate::i18n::tr!("MySQL spatial values cannot be edited losslessly")
        }
        Error::MySqlIntegerOutOfRange => {
            crate::i18n::tr!("Integer is outside the supported MySQL column range")
        }
        Error::MongoInt32OutOfRange => {
            crate::i18n::tr!("Integer is outside the supported MongoDB Int32 range")
        }
        Error::MongoDatePrecision => crate::i18n::tr!("MongoDB BSON dates support millisecond precision only"),
        Error::DuckDbTimestampTzPrecision => {
            crate::i18n::tr!("DuckDB TIMESTAMPTZ supports microsecond precision only")
        }
        Error::DuckDbTemporalPrecision { kind } => {
            crate::i18n::tr!("DuckDB {kind} precision cannot represent this value exactly").replace("{kind}", kind)
        }
        Error::BitWidthOutOfRange => crate::i18n::tr!("Integer is outside the supported BIT range"),
    }
}

pub fn set_cells_message(error: &SetCellsError) -> String {
    match error {
        SetCellsError::TableNotEditable => {
            crate::i18n::tr!("This table cannot be edited, so no cells were set.")
        }
        SetCellsError::NothingSelected => crate::i18n::tr!("No cells are selected."),
        SetCellsError::TooManyCells => crate::i18n::tr!("That is too many cells to set at once"),
        SetCellsError::ReadOnlyColumn { column } => crate::i18n::tr!(
            "{column} is a key, generated or identity column and cannot be set. No cells were changed."
        )
        .replace("{column}", column),
        SetCellsError::NotNullable { column } => {
            crate::i18n::tr!("{column} does not accept NULL. No cells were changed.").replace("{column}", column)
        }
        SetCellsError::NotEditable { column, position } => {
            crate::i18n::tr!("{column} on row {row} can't be edited, so no cells were changed.")
                .replace("{column}", column)
                .replace("{row}", &(position + 1).to_string())
        }
        SetCellsError::InvalidValue { column, error } => {
            crate::i18n::tr!("{column}: {message}. No cells were changed.")
                .replace("{column}", column)
                .replace("{message}", &value_input_message(error))
        }
    }
}

#[cfg(test)]
#[path = "edit_error_text_tests.rs"]
mod tests;
