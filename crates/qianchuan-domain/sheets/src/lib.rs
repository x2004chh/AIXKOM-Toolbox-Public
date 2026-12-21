#![forbid(unsafe_code)]
/// Cell order is the export order, including nonconsecutive column identifiers from XLSX.
#[derive(serde::Deserialize)]
pub struct Cell {
    pub column: String,
    pub text: String,
    pub kind: String,
}
#[derive(serde::Deserialize)]
pub struct Row {
    pub line: String,
    pub cells: Vec<Cell>,
}
#[derive(serde::Deserialize)]
pub struct Sheet {
    pub label: String,
    pub rows: Vec<Row>,
    /// Raised only when the consumer advances past the last complete row.
    #[serde(default)]
    pub error: Option<String>,
}
#[derive(Default)]
pub struct Book {
    pub sheets: Vec<Sheet>,
    /// Raised while advancing the sheet iterator, before a new sheet is yielded.
    pub error: Option<String>,
}
impl Book {
    pub fn iter(&self) -> impl Iterator<Item = Result<&Sheet, String>> {
        self.sheets
            .iter()
            .map(Ok)
            .chain(self.error.iter().cloned().map(Err))
    }
}
impl Sheet {
    pub fn iter(&self) -> impl Iterator<Item = Result<&Row, String>> {
        self.rows
            .iter()
            .map(Ok)
            .chain(self.error.iter().cloned().map(Err))
    }
}
pub trait SheetReader {
    fn read_sheets(&self, filename: &str) -> Result<Book, String>;
}
