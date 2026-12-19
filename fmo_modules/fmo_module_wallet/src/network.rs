use std::str::FromStr;

use anyhow::Context;
use bitcoin::address::NetworkUnchecked;
use bitcoin::{Address, Network, Script};
use fedimint_core::config::{ClientConfig, ClientModuleConfig};
use fedimint_core::core::ModuleInstanceId;
use fedimint_core::encoding::{Decodable, DynRawFallback};
use fedimint_core::module::registry::ModuleDecoderRegistry;
use fedimint_core::module::CommonModuleInit;
use fedimint_wallet_common::config::WalletClientConfig;
use fedimint_wallet_common::WalletCommonInit;

fn wallet_network(module: &ClientModuleConfig) -> anyhow::Result<Network> {
    anyhow::ensure!(
        module.kind == WalletCommonInit::KIND,
        "Module is a {} module, not a wallet module",
        module.kind
    );
    let network = match &module.config {
        DynRawFallback::Raw { raw, .. } => {
            WalletClientConfig::consensus_decode_whole(raw, &ModuleDecoderRegistry::default())
                .context("Wallet client config does not decode")?
                .network
        }
        DynRawFallback::Decoded(config) => config
            .as_any()
            .downcast_ref::<WalletClientConfig>()
            .context("Wallet client config has an unexpected type")?
            .network
            .clone(),
    };
    Ok(network.0)
}

/// The network of the federation's wallet module `instance`
pub(crate) fn federation_wallet_network(
    config: &ClientConfig,
    instance: ModuleInstanceId,
) -> anyhow::Result<Network> {
    wallet_network(
        config
            .modules
            .get(&instance)
            .with_context(|| format!("Federation config has no module instance {instance}"))?,
    )
}

/// The address paying to `script` on `network`
pub(crate) fn script_address(script: &Script, network: Network) -> anyhow::Result<Address> {
    Address::from_script(script, network).context("Output script has no address form")
}

pub(crate) fn address_on_network(
    stored: &str,
    network: Network,
) -> anyhow::Result<Address<NetworkUnchecked>> {
    let script = Address::from_str(stored)?.assume_checked().script_pubkey();
    Ok(script_address(&script, network)?.into_unchecked())
}

#[cfg(test)]
mod tests;
