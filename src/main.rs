use std::{env, path::PathBuf};

use idevice::usbmuxd::UsbmuxdConnection;
use isideload::{
    anisette::remote_v3::RemoteV3AnisetteProvider,
    auth::apple_account::AppleAccount,
    dev::{
        app_ids::AppIdsApi,
        developer_session::{DeveloperSession, TeamsApi},
        teams::DeveloperTeam,
    },
    sideload::{TeamSelection, application::Application},
};

use tracing::Level;
use tracing::info;
use tracing_subscriber::FmtSubscriber;

#[tokio::main]
async fn main() {
    isideload::init().expect("Failed to initialize error reporting");

    let subscriber = FmtSubscriber::builder()
        .with_max_level(Level::INFO)
        .finish();
    tracing::subscriber::set_global_default(subscriber).expect("setting default subscriber failed");

    let args: Vec<String> = env::args().collect();

    let apple_id = args
        .get(1)
        .expect("Please provide the Apple ID to use for installation");
    let apple_password = args.get(2).expect("Please provide the Apple ID password");
    let app_path = PathBuf::from(
        args.get(3)
            .expect("Please provide the path to the app to install"),
    );

    let get_2fa_code = || {
        let mut code = String::new();
        println!("Enter 2FA code:");
        std::io::stdin().read_line(&mut code).unwrap();
        Some(code.trim().to_string())
    };

    let account = AppleAccount::builder(apple_id)
        .anisette_provider(RemoteV3AnisetteProvider::default().set_serial_number("2".to_string()))
        .login(apple_password, get_2fa_code)
        .await;

    let mut account = account.unwrap();

    let mut dev_session = DeveloperSession::from_account(&mut account)
        .await
        .expect("Failed to create developer session");

    let usbmuxd = UsbmuxdConnection::default().await;
    if usbmuxd.is_err() {
        panic!("Failed to connect to usbmuxd: {:?}", usbmuxd.err());
    }
    let mut usbmuxd = usbmuxd.unwrap();

    let devs = usbmuxd.get_devices().await.unwrap();
    if devs.is_empty() {
        panic!("No devices found");
    }

    let team_selection_prompt = |teams: &Vec<DeveloperTeam>| {
        println!("Please select a team:");
        for (index, team) in teams.iter().enumerate() {
            println!(
                "{}: {} ({})",
                index + 1,
                team.name.as_deref().unwrap_or("<Unnamed>"),
                team.team_id
            );
        }
        let mut input = String::new();
        std::io::stdin().read_line(&mut input).unwrap();
        let selection = input.trim().parse::<usize>().ok()?;
        if selection == 0 || selection > teams.len() {
            return None;
        }
        Some(teams[selection - 1].team_id.clone())
    };

    let teams = dev_session.list_teams().await.unwrap();
    let team_selection = TeamSelection::PromptOnce(team_selection_prompt);
    let team = match teams.len() {
        0 => {
            panic!("No developer teams available")
        }
        1 => teams.into_iter().next().unwrap(),
        _ => {
            info!(
                "Multiple developer teams found, {} as per configuration",
                team_selection
            );
            match &team_selection {
                TeamSelection::First => teams.into_iter().next().unwrap(),
                TeamSelection::PromptOnce(prompt_fn) | TeamSelection::PromptAlways(prompt_fn) => {
                    let selection = prompt_fn(&teams)
                        .ok_or_else(|| panic!("No team selected"))
                        .unwrap();
                    teams
                        .into_iter()
                        .find(|t| t.team_id == selection)
                        .ok_or_else(|| panic!("No team found with ID {}", selection))
                        .unwrap()
                }
            }
        }
    };

    let mut app = Application::new(app_path).expect("failed to init Application");

    let main_bundle_id = app.main_bundle_id().unwrap();
    let main_app_name = app.main_app_name().unwrap();
    let main_app_id_str = format!("{}.{}", main_bundle_id, team.team_id);
    app.update_bundle_id(&main_bundle_id, &main_app_id_str)
        .unwrap();
    let app_ids = app
        .register_app_ids(/*&self.extensions_behavior, */ &mut dev_session, &team)
        .await
        .unwrap();
    let main_app_id = match app_ids
        .iter()
        .find(|app_id| app_id.identifier == main_app_id_str)
    {
        Some(id) => id,
        None => {
            panic!(
                "Main app ID {} not found in registered app IDs",
                main_app_id_str
            );
        }
    }
    .clone();

    let provisioning_profile = dev_session
        .download_team_provisioning_profile(&team, &main_app_id, None)
        .await
        .unwrap();

    let result = tokio::fs::write(
        format!("{}.mobileprovision", main_app_name),
        provisioning_profile.encoded_profile.as_ref(),
    )
    .await;

    match result {
        Ok(_) => println!("provisioning profile downloaded successfully"),
        Err(e) => panic!("{}", e),
    }
}
