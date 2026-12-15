mod agent_drafts;
mod agent_registration;
pub use agent_registration::{connect_claude_cli, connect_codex_cli};
mod collection_import;
mod commands;
mod dotenv;
mod git;
mod recovery;
mod session;
#[cfg(feature = "native-validation")]
mod validation;
mod watcher;
use nimblepost_core::workspaces;

use session::Session;
use tauri::{Emitter, Manager};

pub fn run() {
    #[cfg(feature = "native-validation")]
    let started = std::time::Instant::now();
    #[cfg(feature = "native-validation")]
    let directory = validation::directory().expect("Could not open isolated validation directory");
    #[cfg(not(feature = "native-validation"))]
    let context = tauri::generate_context!();
    #[cfg(feature = "native-validation")]
    let context = {
        let mut context = tauri::generate_context!();
        for window in &mut context.config_mut().app.windows {
            window.incognito = true;
            #[cfg(not(target_os = "macos"))]
            {
                window.data_directory = Some(directory.join("webview"));
            }
        }
        context
    };
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(Session::default())
        .manage(collection_import::PendingCollectionImport::default())
        .setup(move |app| {
            #[cfg(not(feature = "native-validation"))]
            let data = app.path().app_data_dir()?;
            #[cfg(feature = "native-validation")]
            let data = validation::setup(app, started, directory)?;
            app.state::<Session>()
                .init_history(data.join("history.json"));
            app.state::<Session>()
                .init_workspaces(data.join("workspaces.json"));
            app.state::<Session>()
                .init_recovery(data.join("recovery.json"));
            app.manage(nimblepost_core::CollectionBase::new(&data));
            app.manage(agent_drafts::Inbox(data.join("agent-drafts")));
            app.manage(nimblepost_core::workspaces::RequestMoveLog::new(&data));
            let handle = app.handle().clone();
            let selection = nimblepost_core::workspaces::DesktopWorkspaceSelection::new(&data);
            app.state::<Session>()
                .init_watcher(&selection, move |change| {
                    let _ = handle.emit("collection-changed", change);
                });
            app.manage(selection);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            agent_registration::codex_connection_setup,
            agent_registration::claude_connection_setup,
            agent_registration::agent_connection_commands,
            agent_registration::register_agent,
            agent_drafts::list_agent_drafts,
            agent_drafts::open_agent_draft,
            agent_drafts::dismiss_agent_draft,
            commands::preview_curl_import,
            collection_import::preview_postman,
            collection_import::choose_openapi,
            collection_import::preview_openapi,
            collection_import::cancel_collection_import,
            collection_import::import_collection,
            commands::read_workspace,
            commands::apply_workspace_selection,
            commands::refresh_workspace_registry,
            commands::follow_request_move,
            commands::refresh_collections,
            commands::inspect_request,
            commands::git_operation,
            commands::git_cancel,
            commands::read_recovery,
            commands::save_recovery,
            commands::create_workspace,
            commands::select_workspace,
            commands::rename_workspace,
            commands::remove_workspace,
            commands::select_collection,
            commands::remove_collection,
            commands::choose_collection,
            commands::open_example,
            commands::create_collection,
            commands::read_collection_base,
            commands::choose_collection_base,
            commands::clear_collection_base,
            commands::create_request,
            commands::create_folder,
            commands::rename_folder,
            commands::rename_request,
            commands::prepare_request_delete,
            commands::cancel_request_delete,
            commands::delete_request,
            commands::duplicate_request,
            commands::read_request,
            commands::read_request_summaries,
            commands::send_request,
            commands::cancel_request,
            commands::read_response,
            commands::release_response,
            commands::choose_run_dataset,
            commands::prepare_collection_run,
            commands::run_collection,
            commands::cancel_collection_run,
            commands::save_document,
            commands::read_defaults,
            commands::read_request_sources,
            commands::create_folder_defaults,
            commands::read_environment,
            commands::release_editor_revision,
            commands::read_variable_context,
            commands::create_environment,
            commands::delete_environment,
            commands::resolve_request,
            commands::export_environment,
            commands::import_environment,
            commands::import_environment_keys,
            dotenv::choose_dotenv,
            commands::read_history,
            commands::set_history_limit,
            commands::clear_history
        ])
        .run(context)
        .expect("Could not start NimblePost");
}
