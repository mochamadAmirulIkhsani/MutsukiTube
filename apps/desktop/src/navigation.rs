//! Typed navigation model for context-aware "Back" navigation.
//
//! Every meaningful screen transition pushes a `NavEntry` onto a bounded stack
//! stored in `AppState.nav_stack`. Back pops exactly the current entry and
//! restores the entry beneath it (the origin), so WatchPage returns to the
//! screen that opened the video instead of always jumping to Home.
//!
//! Temporary media sources (signed stream URLs, libmpv state) are never stored
//! here — only stable identities: video id, anime key, search query, playlist
//! name.

use slint::ComponentHandle;

use crate::{AppWindow, app_context::AppContext, state::AppState};

/// A navigable destination. Each variant carries just enough stable context to
/// restore the screen without re-fetching when cached results are still valid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NavRoute {
    YouTubeHome,
    YouTubeTrending {
        category: String,
    },
    YouTubeSubscriptions {
        channel_id: Option<String>,
        channel_title: Option<String>,
    },
    YouTubeSearch {
        query: String,
    },
    YouTubeHistory,
    YouTubeFavorites,
    YouTubePlaylist {
        name: String,
    },
    AnimeHome,
    AnimeDetails {
        key: String,
    },
    WatchPage {
        video_id: String,
    },
    Settings,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavEntry {
    pub route: NavRoute,
    pub title: String,
}

impl NavEntry {
    pub fn new(route: NavRoute) -> Self {
        Self {
            title: route.title().to_string(),
            route,
        }
    }
}

impl NavRoute {
    /// The Slint `current-page` value that renders this route.
    pub fn page(&self) -> &'static str {
        match self {
            NavRoute::YouTubeHome => "youtube-home",
            NavRoute::YouTubeTrending { .. } => "trending",
            NavRoute::YouTubeSubscriptions { .. } => "subscriptions",
            NavRoute::YouTubeSearch { .. } => "search",
            NavRoute::YouTubeHistory => "history",
            NavRoute::YouTubeFavorites | NavRoute::YouTubePlaylist { .. } => "library",
            NavRoute::AnimeHome | NavRoute::AnimeDetails { .. } => "anime",
            NavRoute::WatchPage { .. } => "watch",
            NavRoute::Settings => "settings",
        }
    }

    pub fn title(&self) -> &'static str {
        match self {
            NavRoute::YouTubeHome => "YouTube Home",
            NavRoute::YouTubeTrending { .. } => "Trending",
            NavRoute::YouTubeSubscriptions { .. } => "Subscriptions",
            NavRoute::YouTubeSearch { .. } => "Search Results",
            NavRoute::YouTubeHistory => "Watch History",
            NavRoute::YouTubeFavorites => "Favorites",
            NavRoute::YouTubePlaylist { .. } => "Playlist",
            NavRoute::AnimeHome => "Anime",
            NavRoute::AnimeDetails { .. } => "Anime Details",
            NavRoute::WatchPage { .. } => "Watch",
            NavRoute::Settings => "Settings",
        }
    }
}

const NAV_STACK_LIMIT: usize = 50;

fn same_route(a: &NavRoute, b: &NavRoute) -> bool {
    match (a, b) {
        (NavRoute::YouTubeHome, NavRoute::YouTubeHome) => true,
        (
            NavRoute::YouTubeTrending { category: c1 },
            NavRoute::YouTubeTrending { category: c2 },
        ) => c1 == c2,
        (
            NavRoute::YouTubeSubscriptions { channel_id: c1, .. },
            NavRoute::YouTubeSubscriptions { channel_id: c2, .. },
        ) => c1 == c2,
        (NavRoute::YouTubeSearch { query: q1 }, NavRoute::YouTubeSearch { query: q2 }) => q1 == q2,
        (NavRoute::YouTubeHistory, NavRoute::YouTubeHistory) => true,
        (NavRoute::YouTubeFavorites, NavRoute::YouTubeFavorites) => true,
        (NavRoute::YouTubePlaylist { name: n1 }, NavRoute::YouTubePlaylist { name: n2 }) => {
            n1 == n2
        }
        (NavRoute::AnimeHome, NavRoute::AnimeHome) => true,
        (NavRoute::AnimeDetails { key: k1 }, NavRoute::AnimeDetails { key: k2 }) => k1 == k2,
        (NavRoute::WatchPage { video_id: v1 }, NavRoute::WatchPage { video_id: v2 }) => v1 == v2,
        (NavRoute::Settings, NavRoute::Settings) => true,
        _ => false,
    }
}

/// Push a navigation entry. Consecutive duplicates (same route + context) are
/// ignored so rapid re-opens do not grow the stack. The stack is capped.
pub fn push_entry(state: &mut AppState, entry: NavEntry) {
    if let Some(last) = state.nav_stack.last()
        && same_route(&last.route, &entry.route)
    {
        return;
    }
    state.nav_stack.push(entry);
    while state.nav_stack.len() > NAV_STACK_LIMIT {
        if state.nav_stack.len() > 1 {
            state.nav_stack.remove(1);
        } else {
            break;
        }
    }
}

/// Pop the current screen and return the destination (the new top of the
/// stack). Returns `None` when only the root remains, meaning there is
/// nowhere to go back to.
pub fn pop_current(state: &mut AppState) -> Option<NavEntry> {
    if state.nav_stack.len() <= 1 {
        return None;
    }
    state.nav_stack.pop()
}

/// Restore UI context for a destination route without re-fetching cached data.
pub fn restore_destination(ui: &AppWindow, route: &NavRoute) {
    match route {
        NavRoute::YouTubeTrending { category } => {
            ui.set_trending_selected_category(category.clone().into());
        }
        NavRoute::YouTubeSubscriptions {
            channel_id,
            channel_title,
        } => {
            ui.set_subscriptions_selected_channel_id(channel_id.clone().unwrap_or_default().into());
            ui.set_subscriptions_selected_channel_title(
                channel_title.clone().unwrap_or_default().into(),
            );
        }
        NavRoute::YouTubeSearch { query } => {
            // Echo the preserved query into the search box. The results already
            // live in `AppState.search_results` and are deliberately not
            // re-fetched here.
            ui.set_search_query(query.clone().into());
        }
        NavRoute::AnimeHome => {
            ui.set_anime_view("home".into());
            ui.set_anime_selected_episode_number(-1);
        }
        NavRoute::AnimeDetails { key } => {
            ui.set_anime_view("details".into());
            ui.set_anime_selected_key(key.clone().into());
        }
        NavRoute::Settings => {
            if let Ok(count) = mutsukitube_storage::get_subscriptions_count() {
                ui.set_subscriptions_count(count as i32);
            }
        }
        _ => {}
    }
}

fn set_page(ui: &AppWindow, route: &NavRoute) {
    ui.set_current_page(route.page().into());
}

/// Re-activate a destination route after navigating back to it. Loads durable
/// data (history / library) when the screen has no cached content yet.
fn activate_route(ui: &AppWindow, context: &AppContext, route: &NavRoute) {
    match route {
        NavRoute::YouTubeHome => {
            ui.invoke_load_home();
        }
        NavRoute::YouTubeTrending { .. } => {
            ui.invoke_load_trending();
        }
        NavRoute::YouTubeSubscriptions {
            channel_id,
            channel_title,
        } => match (channel_id, channel_title) {
            (Some(id), Some(title)) => {
                crate::handlers::subscriptions::select_channel(
                    ui.as_weak(),
                    context.clone(),
                    id.clone(),
                    title.clone(),
                );
            }
            _ => {
                ui.invoke_load_subscriptions();
            }
        },
        NavRoute::YouTubeSearch { query } => {
            if !query.is_empty() {
                let needs_reload = context
                    .state
                    .lock()
                    .map(|state| state.current_query != *query || state.search_results.is_empty())
                    .unwrap_or(false);
                if needs_reload {
                    ui.invoke_search(query.clone().into());
                }
            }
        }
        NavRoute::AnimeDetails { key } => {
            if !key.is_empty() {
                let needs_reload = context
                    .state
                    .lock()
                    .map(|state| state.anime_selected_key != *key)
                    .unwrap_or(false);
                if needs_reload {
                    ui.invoke_anime_select(key.clone().into());
                }
            }
        }
        NavRoute::YouTubeHistory => {
            ui.invoke_show_history();
        }
        NavRoute::YouTubeFavorites => {
            ui.set_library_mode("favorites".into());
            ui.set_selected_playlist("".into());
            ui.invoke_refresh_library();
        }
        NavRoute::YouTubePlaylist { name } => {
            ui.set_library_mode("playlist".into());
            ui.set_selected_playlist(name.clone().into());
            ui.invoke_refresh_library();
        }
        NavRoute::Settings => {
            if let Ok(count) = mutsukitube_storage::get_subscriptions_count() {
                ui.set_subscriptions_count(count as i32);
            }
        }
        _ => {}
    }
}

/// Navigate to a new screen: push an entry, show its page, restore context,
/// and activate the destination.
pub fn push_navigation(ui: &AppWindow, context: &AppContext, entry: NavEntry) {
    let route = entry.route.clone();
    {
        let Ok(mut state) = context.state.lock() else {
            return;
        };
        push_entry(&mut state, entry);
        set_page(ui, &route);
        restore_destination(ui, &route);
    }
    activate_route(ui, context, &route);
}

/// Go back exactly one screen: pop the current entry, show and restore the
/// destination, and activate it. Returns `false` when there is no destination
/// (root).
pub fn navigate_back(ui: &AppWindow, context: &AppContext) -> bool {
    let destination = {
        let Ok(mut state) = context.state.lock() else {
            return false;
        };
        match pop_current(&mut state) {
            Some(_) => state.nav_stack.last().map(|entry| entry.route.clone()),
            None => None,
        }
    };

    let Some(route) = destination else {
        return false;
    };

    set_page(ui, &route);
    restore_destination(ui, &route);
    activate_route(ui, context, &route);

    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state_with_stack(routes: Vec<NavRoute>) -> AppState {
        AppState {
            nav_stack: routes.into_iter().map(NavEntry::new).collect(),
            ..AppState::default()
        }
    }

    #[test]
    fn push_entry_appends_and_ignores_consecutive_duplicates() {
        let mut state = state_with_stack(vec![NavRoute::YouTubeHome]);

        push_entry(&mut state, NavEntry::new(NavRoute::YouTubeHome));
        assert_eq!(state.nav_stack.len(), 1);

        push_entry(
            &mut state,
            NavEntry::new(NavRoute::YouTubeSearch {
                query: "naruto".into(),
            }),
        );
        assert_eq!(state.nav_stack.len(), 2);

        // Consecutive duplicate of the top is ignored.
        push_entry(
            &mut state,
            NavEntry::new(NavRoute::YouTubeSearch {
                query: "naruto".into(),
            }),
        );
        assert_eq!(state.nav_stack.len(), 2);

        // Different query pushes.
        push_entry(
            &mut state,
            NavEntry::new(NavRoute::YouTubeSearch {
                query: "bleach".into(),
            }),
        );
        assert_eq!(state.nav_stack.len(), 3);
    }

    #[test]
    fn pop_current_removes_top_and_reveals_previous() {
        let mut state = state_with_stack(vec![
            NavRoute::YouTubeHome,
            NavRoute::YouTubeSearch {
                query: "naruto".into(),
            },
            NavRoute::WatchPage {
                video_id: "abc123".into(),
            },
        ]);

        let destination = pop_current(&mut state).unwrap();

        assert_eq!(
            destination.route,
            NavRoute::WatchPage {
                video_id: "abc123".into()
            }
        );
        assert_eq!(
            state.nav_stack.last().map(|e| e.route.clone()),
            Some(NavRoute::YouTubeSearch {
                query: "naruto".into()
            })
        );
    }

    #[test]
    fn pop_current_keeps_the_root() {
        let mut state = state_with_stack(vec![NavRoute::YouTubeHome]);

        assert!(pop_current(&mut state).is_none());
        assert_eq!(state.nav_stack.len(), 1);
    }

    #[test]
    fn stack_is_capped() {
        let mut state = state_with_stack(vec![]);

        for i in 0..(NAV_STACK_LIMIT + 10) {
            push_entry(
                &mut state,
                NavEntry::new(NavRoute::YouTubeSearch {
                    query: format!("q{i}"),
                }),
            );
        }

        assert!(state.nav_stack.len() <= NAV_STACK_LIMIT);
        // The oldest entries are dropped from the bottom.
        assert_eq!(
            state.nav_stack.first().map(|e| e.route.clone()),
            Some(NavRoute::YouTubeSearch { query: "q0".into() })
        );
    }

    #[test]
    fn same_route_with_different_context_is_not_a_duplicate() {
        let mut state = state_with_stack(vec![NavRoute::YouTubeHome]);

        push_entry(
            &mut state,
            NavEntry::new(NavRoute::YouTubeSearch {
                query: "naruto".into(),
            }),
        );
        push_entry(
            &mut state,
            NavEntry::new(NavRoute::YouTubeSearch {
                query: "bleach".into(),
            }),
        );

        assert_eq!(state.nav_stack.len(), 3);
    }
}
