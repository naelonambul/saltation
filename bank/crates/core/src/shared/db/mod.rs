mod migrations;
pub use bank_common::shared::db::*;
pub use migrations::{MIGRATIONS, Migration};
#[derive(Clone)]
pub struct Db(bank_common::shared::db::Db);
impl std::ops::Deref for Db {
    type Target = bank_common::shared::db::Db;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl Db {
    pub fn connect(config: &DbConfig) -> Result<Self, DbError> {
        bank_common::shared::db::Db::connect(config).map(Self)
    }
    pub async fn migrate(&self) -> Result<usize, DbError> {
        self.migrate_with(migrations::apply).await
    }
}
impl From<bank_common::shared::db::Db> for Db {
    fn from(db: bank_common::shared::db::Db) -> Self {
        Self(db)
    }
}
impl From<Db> for bank_common::shared::db::Db {
    fn from(db: Db) -> Self {
        db.0
    }
}
