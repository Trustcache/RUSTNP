#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Screen {
    Login,
    Home,
    Timetable,
    Modules,
    ModuleClasses(String),
    Attendance,
    ECard,
    Notifications,
    NotificationDetail(i64),
    Exams,
    Balance,
    McList,
    McDetail,
    McSubmit,
    More,
    Settings,
    Diagnostics,
}

impl Screen {
    pub fn title(&self) -> &'static str {
        match self {
            Self::Login => "Sign in",
            Self::Home => "Home",
            Self::Timetable => "Timetable",
            Self::Modules => "Modules",
            Self::ModuleClasses(_) => "Module classes",
            Self::Attendance => "Attendance",
            Self::ECard => "eCard",
            Self::Notifications => "Notifications",
            Self::NotificationDetail(_) => "Notification",
            Self::Exams => "Exam results",
            Self::Balance => "Outstanding balance",
            Self::McList => "Medical certificates",
            Self::McDetail => "Medical certificate details",
            Self::McSubmit => "Submit medical certificate",
            Self::More => "More",
            Self::Settings => "Settings",
            Self::Diagnostics => "Diagnostics",
        }
    }
}
