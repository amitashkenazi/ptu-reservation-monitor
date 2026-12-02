use std::io::{BufRead, IsTerminal, Write};

use anyhow::{bail, Context, Result};
use ptu_azure::{AzureAccount, AzureAuth, ReservationOrder};

use crate::{
    color::{self, Style},
    CollectionArgs,
};

pub async fn run(scope: &mut CollectionArgs) -> Result<()> {
    if !std::io::stdin().is_terminal() || !std::io::stderr().is_terminal() {
        bail!("guided analysis requires an interactive terminal; for scripts, specify --subscription or --all-subscriptions and --inventory-only or --reservation-order");
    }
    eprintln!("{}", color::stderr(
        "Guided analysis uses your existing Azure CLI login. No Azure resources will be changed."
    , Style::Heading));
    let accounts = ptu_azure::cli_accounts()
        .await
        .context("listing accessible subscriptions; run az login (or az login --tenant <tenant-id>) and retry")?;
    let mut input = std::io::stdin().lock();
    let mut output = std::io::stderr().lock();
    if select_scope(scope, &accounts, &mut input, &mut output)? {
        writeln!(output, "{}", color::stderr("Discovering reservation orders visible to your identity; these may extend beyond the selected inventory subscriptions.", Style::Heading))?;
        output.flush()?;
        let result = async {
            let auth =
                AzureAuth::select(scope.tenant.as_deref(), &scope.subscription, false).await?;
            ptu_azure::discover_reservation_orders(auth).await
        }
        .await;
        handle_discovery_result(scope, result, &mut input, &mut output)?;
    }
    confirm(scope, &accounts, &mut input, &mut output)
}

fn select_scope(
    scope: &mut CollectionArgs,
    accounts: &[AzureAccount],
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<bool> {
    let accounts: Vec<_> = accounts
        .iter()
        .filter(|account| {
            (account.state.is_empty() || account.state.eq_ignore_ascii_case("enabled"))
                && scope
                    .tenant
                    .as_ref()
                    .is_none_or(|tenant| account.tenant_id.eq_ignore_ascii_case(tenant))
        })
        .collect();
    let mut tenants: Vec<_> = accounts
        .iter()
        .map(|account| account.tenant_id.clone())
        .collect();
    tenants.sort();
    tenants.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    if tenants.is_empty() {
        bail!("no enabled subscriptions are visible for the requested tenant; run az login --tenant <tenant-id> and retry");
    }
    writeln!(
        output,
        "{}",
        color::stderr(
            "\nAccessible tenants (from Azure CLI account metadata):",
            Style::Heading
        )
    )?;
    for (index, tenant) in tenants.iter().enumerate() {
        writeln!(output, "  {}. {tenant}", index + 1)?;
    }
    let tenant = if scope.tenant.is_some() {
        tenants[0].clone()
    } else {
        loop {
            let answer = prompt(input, output, "Select tenant number (q to cancel): ")?;
            match numbers(&answer, tenants.len()) {
                Ok(indices) if indices.len() == 1 => break tenants[indices[0]].clone(),
                _ => writeln!(
                    output,
                    "{}",
                    color::stderr("Enter one of the listed tenant numbers.", Style::Warning)
                )?,
            }
        }
    };
    let mut subscriptions: Vec<_> = accounts
        .into_iter()
        .filter(|account| account.tenant_id.eq_ignore_ascii_case(&tenant))
        .collect();
    subscriptions.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
    writeln!(
        output,
        "{}",
        color::stderr(
            format!("\nEnabled subscriptions in tenant {tenant}:"),
            Style::Heading
        )
    )?;
    for (index, account) in subscriptions.iter().enumerate() {
        writeln!(output, "  {}. {} ({})", index + 1, account.name, account.id)?;
    }
    let selected = if scope.all_subscriptions {
        (0..subscriptions.len()).collect::<Vec<_>>()
    } else if !scope.subscription.is_empty() {
        let mut selected = Vec::new();
        for filter in &scope.subscription {
            let matches: Vec<_> = subscriptions
                .iter()
                .enumerate()
                .filter(|(_, account)| {
                    account.id.eq_ignore_ascii_case(filter)
                        || account.name.eq_ignore_ascii_case(filter)
                })
                .map(|(index, _)| index)
                .collect();
            if matches.len() != 1 {
                bail!("subscription `{filter}` is missing or ambiguous in the selected tenant; use a subscription UUID");
            }
            selected.extend(matches);
        }
        selected
    } else {
        loop {
            let answer = prompt(
                input,
                output,
                "Select subscription numbers separated by commas, or 'all' (q to cancel): ",
            )?;
            if answer.eq_ignore_ascii_case("all") {
                break (0..subscriptions.len()).collect();
            }
            match numbers(&answer, subscriptions.len()) {
                Ok(indices) => break indices,
                Err(_) => writeln!(
                    output,
                    "{}",
                    color::stderr(
                        "Enter listed numbers, such as 1 or 1,2, or 'all'.",
                        Style::Warning
                    )
                )?,
            }
        }
    };
    scope.tenant = Some(tenant);
    scope.subscription = selected
        .into_iter()
        .map(|index| subscriptions[index].id.clone())
        .collect();
    scope.subscription.sort();
    scope.subscription.dedup();
    // Freeze the confirmed set rather than rediscovering a broader set during collection.
    scope.all_subscriptions = false;
    let mut discover = false;
    if !scope.inventory_only && scope.reservation_order.is_empty() {
        writeln!(
            output,
            "{}",
            color::stderr(
                "\nReservation coverage requires separate reservation read permissions.",
                Style::Warning
            )
        )?;
        loop {
            let mode = prompt(
                input,
                output,
                "Reservation mode: 1. Inventory only (coverage unknown), 2. Automatically discover visible reservation orders (may span subscriptions) [default]: ",
            )?;
            match mode.as_str() {
                "1" => {
                    scope.inventory_only = true;
                    break;
                }
                "" | "2" => discover = true,
                _ => {
                    writeln!(output, "{}", color::stderr("Enter 1 or 2.", Style::Warning))?;
                    continue;
                }
            }
            break;
        }
    }
    scope.validate()?;
    Ok(discover)
}

fn handle_discovery_result(
    scope: &mut CollectionArgs,
    result: Result<Vec<ReservationOrder>>,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<()> {
    match result {
        Ok(orders) => apply_discovered_orders(scope, orders, output),
        Err(error) => {
            writeln!(
                output,
                "{}",
                color::stderr(
                    "\nWarning: automatic reservation order discovery failed.",
                    Style::Error
                )
            )?;
            writeln!(output, "{}", color::stderr("You may not have permission to list reservation orders. Subscription read access does not grant reservation read access.", Style::Warning))?;
            writeln!(
                output,
                "Other authentication or connectivity errors can also cause discovery to fail."
            )?;
            writeln!(
                output,
                "{}",
                color::stderr(format!("Diagnostic: {error:#}"), Style::Error)
            )?;
            writeln!(output, "Ask your reservation administrator for read-only access, or retry with approved --reservation-order IDs if you can read specific orders.")?;
            writeln!(
                output,
                "{}", color::stderr("Continuing without reservations leaves coverage unknown, not confirmed uncovered.", Style::Warning)
            )?;
            let answer = prompt(input, output, "Continue with inventory only? [y/N]: ")?;
            if !answer.eq_ignore_ascii_case("y") && !answer.eq_ignore_ascii_case("yes") {
                bail!("guided analysis cancelled after reservation discovery failed; no collection started");
            }
            scope.inventory_only = true;
            scope.reservation_order.clear();
            Ok(())
        }
    }
}

fn apply_discovered_orders(
    scope: &mut CollectionArgs,
    mut orders: Vec<ReservationOrder>,
    output: &mut impl Write,
) -> Result<()> {
    orders.sort_by_key(|order| order.id);
    orders.dedup_by_key(|order| order.id);
    if orders.is_empty() {
        scope.inventory_only = true;
        writeln!(output, "{}", color::stderr("No reservation orders are visible to this identity. Continuing as inventory-only: coverage is unknown, not confirmed uncovered.", Style::Warning))?;
    } else {
        writeln!(
            output,
            "{}",
            color::stderr("\nDiscovered reservation orders:", Style::Success)
        )?;
        for order in &orders {
            writeln!(output, "  {} ({})", order.name, order.id)?;
        }
    }
    scope.reservation_order = orders.into_iter().map(|order| order.id).collect();
    Ok(())
}

fn confirm(
    scope: &CollectionArgs,
    accounts: &[AzureAccount],
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<()> {
    scope.validate()?;
    writeln!(
        output,
        "{}",
        color::stderr("\nConfirm read-only collection:", Style::Heading)
    )?;
    writeln!(output, "  Tenant: {}", scope.tenant.as_deref().unwrap())?;
    for account in accounts
        .iter()
        .filter(|account| scope.subscription.contains(&account.id))
    {
        writeln!(output, "  Subscription: {} ({})", account.name, account.id)?;
    }
    writeln!(
        output,
        "  Resource group: {}; account: {}",
        scope
            .resource_group
            .as_deref()
            .unwrap_or("all in selected subscriptions"),
        scope.account.as_deref().unwrap_or("all in selected scope")
    )?;
    if scope.inventory_only {
        writeln!(
            output,
            "{}",
            color::stderr(
                "  Reservations: skipped; coverage remains unknown",
                Style::Warning
            )
        )?;
    } else {
        writeln!(
            output,
            "  Approved reservation orders: {:?}",
            scope.reservation_order
        )?;
    }
    writeln!(
        output,
        "  Azure Monitor usage is attempted. A local snapshot and HTML report will be saved."
    )?;
    if scope.retain_raw {
        writeln!(
            output,
            "{}",
            color::stderr("  Raw Azure payload retention is enabled.", Style::Warning)
        )?;
    }
    let answer = prompt(input, output, "Start analysis? [y/N]: ")?;
    if !answer.eq_ignore_ascii_case("y") && !answer.eq_ignore_ascii_case("yes") {
        bail!("guided analysis cancelled; no collection started");
    }
    Ok(())
}

fn prompt(input: &mut impl BufRead, output: &mut impl Write, message: &str) -> Result<String> {
    write!(output, "{}", color::stderr(message, Style::Heading))?;
    output.flush()?;
    let mut answer = String::new();
    if input.read_line(&mut answer)? == 0 {
        bail!("guided analysis cancelled: input closed; no collection started");
    }
    let answer = answer.trim().to_owned();
    if answer.eq_ignore_ascii_case("q") {
        bail!("guided analysis cancelled; no collection started");
    }
    Ok(answer)
}

fn numbers(answer: &str, count: usize) -> Result<Vec<usize>> {
    let mut indices = Vec::new();
    for part in answer.split(',') {
        let number: usize = part.trim().parse().context("invalid selection")?;
        if number == 0 || number > count {
            bail!("selection outside listed choices");
        }
        indices.push(number - 1);
    }
    indices.sort();
    indices.dedup();
    Ok(indices)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;
    use crate::{AnalyzeArgs, Cli, Command};
    use clap::Parser;
    use uuid::Uuid;

    fn select(
        scope: &mut CollectionArgs,
        accounts: &[AzureAccount],
        input: &mut impl BufRead,
        output: &mut impl Write,
    ) -> Result<()> {
        assert!(!select_scope(scope, accounts, input, output)?);
        confirm(scope, accounts, input, output)
    }

    fn args(flags: &[&str]) -> AnalyzeArgs {
        let mut arguments = vec!["ptu", "analyze"];
        arguments.extend_from_slice(flags);
        let Command::Analyze(args) = Cli::try_parse_from(arguments).unwrap().command else {
            unreachable!()
        };
        args
    }

    fn accounts() -> Vec<AzureAccount> {
        [
            ("sub-a", "Alpha", "tenant-a", "Enabled"),
            ("sub-b", "Beta", "tenant-a", "Enabled"),
            ("sub-c", "Other tenant", "tenant-b", "Enabled"),
            ("sub-d", "Disabled", "tenant-a", "Disabled"),
        ]
        .into_iter()
        .map(|(id, name, tenant, state)| AzureAccount {
            id: id.into(),
            name: name.into(),
            tenant_id: tenant.into(),
            state: state.into(),
        })
        .collect()
    }

    #[test]
    fn bare_analysis_is_guided_but_explicit_commands_are_not() {
        assert!(args(&[]).needs_guidance());
        assert!(args(&["--tenant", "tenant-a"]).needs_guidance());
        assert!(!args(&["--subscription", "sub-a"]).needs_guidance());
        assert!(!args(&["--all-subscriptions"]).needs_guidance());
        assert!(args(&["--guided", "--subscription", "sub-a"]).needs_guidance());
    }

    #[test]
    fn selection_retries_invalid_input_and_preserves_inventory_opt_out() {
        let mut scope = args(&[]).scope;
        let mut output = Vec::new();
        select(
            &mut scope,
            &accounts(),
            &mut Cursor::new("0\n1\n\n4\n2,2\n1\ny\n"),
            &mut output,
        )
        .unwrap();
        assert_eq!(scope.tenant.as_deref(), Some("tenant-a"));
        assert_eq!(scope.subscription, ["sub-b"]);
        assert!(scope.inventory_only);
        assert!(!scope.all_subscriptions);
        let output = String::from_utf8(output).unwrap();
        assert!(!output.contains("Disabled"));
        assert!(output.contains("coverage remains unknown"));
    }

    #[test]
    fn all_is_explicit_and_frozen_to_enabled_subscriptions_in_one_tenant() {
        let mut scope = args(&[]).scope;
        select(
            &mut scope,
            &accounts(),
            &mut Cursor::new("1\nall\n1\nyes\n"),
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!(scope.subscription, ["sub-a", "sub-b"]);
        assert!(!scope.all_subscriptions);
    }

    #[test]
    fn automatic_discovery_freezes_visible_orders_and_requires_confirmation() {
        let mut scope = args(&[]).scope;
        let id = "00000000-0000-0000-0000-000000000001";
        let mut input = Cursor::new("2\n1\n\ny\n");
        let mut output = Vec::new();
        assert!(select_scope(&mut scope, &accounts(), &mut input, &mut output,).unwrap());
        let orders = vec![
            ReservationOrder {
                id: Uuid::parse_str(id).unwrap(),
                name: "PTU purchase".into(),
            },
            ReservationOrder {
                id: Uuid::parse_str(id).unwrap(),
                name: "Duplicate".into(),
            },
            ReservationOrder {
                id: Uuid::parse_str("00000000-0000-0000-0000-000000000002").unwrap(),
                name: "Second purchase".into(),
            },
        ];
        apply_discovered_orders(&mut scope, orders, &mut output).unwrap();
        confirm(&scope, &accounts(), &mut input, &mut output).unwrap();
        assert_eq!(scope.tenant.as_deref(), Some("tenant-b"));
        assert_eq!(scope.subscription, ["sub-c"]);
        assert!(!scope.inventory_only);
        assert_eq!(scope.reservation_order.len(), 2);
        let output = String::from_utf8(output).unwrap();
        assert!(output.contains("PTU purchase"));
        assert!(output.contains("Second purchase"));
        assert!(output.contains("Start analysis?"));
        assert!(!output.contains("Enter approved reservation-order UUIDs"));
        assert!(confirm(
            &scope,
            &accounts(),
            &mut Cursor::new("n\n"),
            &mut Vec::new()
        )
        .is_err());
    }

    #[test]
    fn no_visible_orders_preserves_unknown_coverage_and_manual_orders_skip_discovery() {
        let mut scope = args(&[]).scope;
        let mut input = Cursor::new("1\n1\n2\ny\n");
        let mut output = Vec::new();
        assert!(select_scope(&mut scope, &accounts(), &mut input, &mut output).unwrap());
        apply_discovered_orders(&mut scope, vec![], &mut output).unwrap();
        confirm(&scope, &accounts(), &mut input, &mut output).unwrap();
        assert!(scope.inventory_only);
        assert!(scope.reservation_order.is_empty());
        assert!(String::from_utf8(output)
            .unwrap()
            .contains("unknown, not confirmed uncovered"));

        let id = "00000000-0000-0000-0000-000000000001";
        let mut scope = args(&[
            "--tenant",
            "tenant-a",
            "--subscription",
            "sub-a",
            "--reservation-order",
            id,
        ])
        .scope;
        select(
            &mut scope,
            &accounts(),
            &mut Cursor::new("y\n"),
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!(scope.reservation_order, [Uuid::parse_str(id).unwrap()]);
    }

    #[test]
    fn discovery_failure_explains_permissions_and_requires_explicit_inventory_fallback() {
        for diagnostic in [
            "Azure ARM request failed with 403 Forbidden",
            "request timed out",
        ] {
            let mut scope = args(&[]).scope;
            let mut output = Vec::new();
            handle_discovery_result(
                &mut scope,
                Err(anyhow::anyhow!(diagnostic)),
                &mut Cursor::new("yes\n"),
                &mut output,
            )
            .unwrap();
            assert!(scope.inventory_only);
            assert!(scope.reservation_order.is_empty());
            let output = String::from_utf8(output).unwrap();
            assert!(output.contains("may not have permission"));
            assert!(output.contains(diagnostic));
            assert!(output.contains("coverage unknown, not confirmed uncovered"));
            assert!(confirm(
                &scope,
                &accounts(),
                &mut Cursor::new("n\n"),
                &mut Vec::new()
            )
            .is_err());
        }
    }

    #[test]
    fn discovery_failure_cancels_on_no_empty_input_or_eof() {
        for answer in ["n\n", "\n", "", "q\n"] {
            let mut scope = args(&[]).scope;
            let error = handle_discovery_result(
                &mut scope,
                Err(anyhow::anyhow!("403 Forbidden")),
                &mut Cursor::new(answer),
                &mut Vec::new(),
            )
            .unwrap_err();
            assert!(error.to_string().contains("cancelled"));
            assert!(!scope.inventory_only);
        }
    }

    #[test]
    fn cancellation_eof_and_default_confirmation_never_authorize_collection() {
        for answers in ["q\n", "", "1\n1\n1\n\n", "1\n1\n1\nn\n", "1\n1\n1\n"] {
            let error = select(
                &mut args(&[]).scope,
                &accounts(),
                &mut Cursor::new(answers),
                &mut Vec::new(),
            )
            .unwrap_err();
            assert!(error.to_string().contains("cancelled"));
        }
    }

    #[test]
    fn explicit_scope_is_preserved_and_cross_tenant_or_multi_group_scope_is_rejected() {
        let mut scope = args(&[
            "--guided",
            "--tenant",
            "tenant-a",
            "--subscription",
            "Beta",
            "--resource-group",
            "rg",
            "--account",
            "aoai",
            "--inventory-only",
        ])
        .scope;
        select(
            &mut scope,
            &accounts(),
            &mut Cursor::new("y\n"),
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!(scope.subscription, ["sub-b"]);
        assert_eq!(scope.resource_group.as_deref(), Some("rg"));
        assert_eq!(scope.account.as_deref(), Some("aoai"));
        let mut scope = args(&["--guided", "--subscription", "sub-c"]).scope;
        assert!(select(
            &mut scope,
            &accounts(),
            &mut Cursor::new("1\n"),
            &mut Vec::new()
        )
        .is_err());
        let mut scope = args(&[
            "--guided",
            "--subscription",
            "sub-a",
            "--resource-group",
            "rg",
        ])
        .scope;
        scope.subscription.clear();
        assert!(select(
            &mut scope,
            &accounts(),
            &mut Cursor::new("1\nall\n1\n"),
            &mut Vec::new()
        )
        .is_err());
    }
}
