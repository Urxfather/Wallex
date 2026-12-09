#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AppRoute {
    Explore,
    Categories,
    LiveWallpapers,
    Community,
    MyDevices,
    Favorites,
    Downloads,
    Settings,
}

impl AppRoute {
    pub const ALL_USER_ROUTES: [AppRoute; 8] = [
        AppRoute::Explore,
        AppRoute::Categories,
        AppRoute::LiveWallpapers,
        AppRoute::Community,
        AppRoute::MyDevices,
        AppRoute::Favorites,
        AppRoute::Downloads,
        AppRoute::Settings,
    ];

    pub fn id(&self) -> &'static str {
        match self {
            Self::Explore => "explore",
            Self::Categories => "categories",
            Self::LiveWallpapers => "live",
            Self::Community => "community",
            Self::MyDevices => "devices",
            Self::Favorites => "favorites",
            Self::Downloads => "downloads",
            Self::Settings => "settings",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Explore => "Explore",
            Self::Categories => "Categories",
            Self::LiveWallpapers => "Live Wallpapers",
            Self::Community => "Community",
            Self::MyDevices => "My Devices",
            Self::Favorites => "Favorites",
            Self::Downloads => "Downloads",
            Self::Settings => "Settings",
        }
    }

    pub fn icon_name(&self) -> &'static str {
        match self {
            Self::Explore => "wallex-explore-symbolic",
            Self::Categories => "wallex-categories-symbolic",
            Self::LiveWallpapers => "media-playback-start-symbolic",
            Self::Community => "wallex-community-symbolic",
            Self::MyDevices => "wallex-devices-symbolic",
            Self::Favorites => "wallex-favorites-symbolic",
            Self::Downloads => "wallex-downloads-symbolic",
            Self::Settings => "wallex-settings-symbolic",
        }
    }

    pub fn subtitle(&self) -> &'static str {
        match self {
            Self::Explore => "Curated desktop collection",
            Self::Categories => "Browse by visual theme",
            Self::LiveWallpapers => "Animated video wallpapers & audio controls",
            Self::Community => "Creator showcases & attributions",
            Self::MyDevices => "Connected displays & wallpaper sync",
            Self::Favorites => "Saved wallpapers",
            Self::Downloads => "Saved local wallpaper files",
            Self::Settings => "Appearance, downloads, wallpaper & diagnostics",
        }
    }
}
