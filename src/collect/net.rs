//! Rede: interfaces físicas (Ethernet e Wi-Fi), link e taxas de envio/recebimento.
//!
//! A lista vem do `GetIfTable2` (redescoberta a cada 30 s); a cada coleta só `GetIfEntry2` de
//! cada interface conhecida, mais barato.

use std::ffi::c_void;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HANDLE;
use windows::Win32::NetworkManagement::IpHelper::{
    FreeMibTable, GetIfEntry2, GetIfTable2, IF_TYPE_ETHERNET_CSMACD, IF_TYPE_IEEE80211,
    MIB_IF_ROW2, MIB_IF_TABLE2,
};
use windows::Win32::NetworkManagement::Ndis::MediaConnectStateConnected;
use windows::Win32::NetworkManagement::WiFi::{
    WLAN_BSS_ENTRY, WLAN_BSS_LIST, WLAN_CONNECTION_ATTRIBUTES, WlanCloseHandle, WlanFreeMemory,
    WlanGetNetworkBssList, WlanOpenHandle, WlanQueryInterface, wlan_interface_state_connected,
    wlan_intf_opcode_channel_number, wlan_intf_opcode_current_connection, wlan_intf_opcode_rssi,
};
use windows::core::GUID;

use crate::model::{Metric, Nic, WifiInfo, fail, neutral};
use crate::win::from_wide;

/// `NDIS_LINK_SPEED_UNKNOWN`: o driver não informou a velocidade.
const LINK_SPEED_UNKNOWN: u64 = u64::MAX;

const REDISCOVER: Duration = Duration::from_secs(30);
/// Intervalo mínimo entre consultas síncronas ao `wlanapi.dll` (SSID/RSSI/canal). O driver Wi-Fi
/// bloqueia ~25–30 ms em `WlanQueryInterface(rssi)`, enquanto o tráfego em bps vem do
/// `GetIfEntry2` a cada tick (~<1 ms).
const WIFI_REFRESH: Duration = Duration::from_secs(5);

// Bits de `InterfaceAndOperStatusFlags`.
const HARDWARE_INTERFACE: u8 = 1 << 0;
const FILTER_INTERFACE: u8 = 1 << 1;

struct Known {
    row: Box<MIB_IF_ROW2>,
    /// Nome e descrição em cache (decodificados só na descoberta a cada 30 s).
    alias: String,
    description: String,
    /// (instante, recebidos, enviados) da coleta anterior.
    last: Option<(Instant, u64, u64)>,
    /// Cache de `(BSSID, canal) -> banda` para evitar `WlanGetNetworkBssList` (~60 ms) a cada tick.
    wifi_band: Option<([u8; 6], Option<u32>, Option<&'static str>)>,
    /// Última leitura de metadados Wi-Fi e quando foi feita (evita bloquear a thread rápida a cada 1 s).
    wifi_cache: Option<(Instant, Option<WifiInfo>)>,
}

/// Handle do cliente Native Wi-Fi (`WlanOpenHandle`); fechado no Drop.
struct WlanClient(HANDLE);

impl WlanClient {
    fn open() -> Option<Self> {
        let mut negotiated = 0u32;
        let mut handle = HANDLE::default();
        // SAFETY: ponteiros locais válidos; versão 2 = Windows Vista+.
        let r = unsafe { WlanOpenHandle(2, None, &raw mut negotiated, &raw mut handle) };
        (r == 0 && !handle.is_invalid()).then_some(Self(handle))
    }

    fn query_wifi(
        &self,
        guid: &GUID,
        band_cache: &mut Option<([u8; 6], Option<u32>, Option<&'static str>)>,
    ) -> Option<WifiInfo> {
        let conn_mem = self.query_raw(guid, wlan_intf_opcode_current_connection)?;
        if conn_mem.size < size_of::<WLAN_CONNECTION_ATTRIBUTES>() {
            return None;
        }
        // SAFETY: `conn_mem.ptr` foi alocado pelo `WlanQueryInterface` com pelo menos
        // `size_of::<WLAN_CONNECTION_ATTRIBUTES>()` bytes e permanece válido até o Drop.
        let conn = unsafe { &*(conn_mem.ptr as *const WLAN_CONNECTION_ATTRIBUTES) };
        if conn.isState != wlan_interface_state_connected {
            *band_cache = None;
            return None;
        }
        let assoc = &conn.wlanAssociationAttributes;
        let ssid_len = (assoc.dot11Ssid.uSSIDLength as usize).min(assoc.dot11Ssid.ucSSID.len());
        let ssid = String::from_utf8_lossy(&assoc.dot11Ssid.ucSSID[..ssid_len])
            .trim()
            .to_string();

        let rssi_dbm = self.query_i32(guid, wlan_intf_opcode_rssi);
        let channel = self.query_u32(guid, wlan_intf_opcode_channel_number);
        let band = match *band_cache {
            Some((bssid, ch, cached)) if bssid == assoc.dot11Bssid && ch == channel => cached,
            _ => {
                let b = self
                    .bss_frequency_khz(
                        guid,
                        &assoc.dot11Ssid,
                        assoc.dot11BssType,
                        conn.wlanSecurityAttributes.bSecurityEnabled.as_bool(),
                        &assoc.dot11Bssid,
                    )
                    .and_then(band_from_khz)
                    .or_else(|| channel.and_then(band_from_channel));
                *band_cache = Some((assoc.dot11Bssid, channel, b));
                b
            }
        };
        let standard = wifi_standard(assoc.dot11PhyType.0, band);
        let security = wifi_security(
            conn.wlanSecurityAttributes.dot11AuthAlgorithm.0,
            conn.wlanSecurityAttributes.bSecurityEnabled.as_bool(),
        );
        Some(WifiInfo {
            ssid,
            standard,
            band,
            channel,
            signal_pct: assoc.wlanSignalQuality.min(100),
            rssi_dbm,
            tx_rate_bps: u64::from(assoc.ulTxRate).saturating_mul(1000),
            rx_rate_bps: u64::from(assoc.ulRxRate).saturating_mul(1000),
            security,
        })
    }

    fn query_raw(
        &self,
        guid: &GUID,
        opcode: windows::Win32::NetworkManagement::WiFi::WLAN_INTF_OPCODE,
    ) -> Option<WlanBuf> {
        let mut size = 0u32;
        let mut ptr: *mut c_void = std::ptr::null_mut();
        // SAFETY: handle válido e ponteiros locais; memória devolvida liberada por `WlanBuf`.
        let r = unsafe {
            WlanQueryInterface(
                self.0,
                guid,
                opcode,
                None,
                &raw mut size,
                &raw mut ptr,
                None,
            )
        };
        (r == 0 && !ptr.is_null()).then_some(WlanBuf {
            ptr,
            size: size as usize,
        })
    }

    fn query_i32(
        &self,
        guid: &GUID,
        opcode: windows::Win32::NetworkManagement::WiFi::WLAN_INTF_OPCODE,
    ) -> Option<i32> {
        let buf = self.query_raw(guid, opcode)?;
        if buf.size < size_of::<i32>() {
            return None;
        }
        // SAFETY: `buf.ptr` tem pelo menos 4 bytes válidos; `read_unaligned` evita exigência de alinhamento.
        Some(unsafe { std::ptr::read_unaligned(buf.ptr.cast::<i32>()) })
    }

    fn query_u32(
        &self,
        guid: &GUID,
        opcode: windows::Win32::NetworkManagement::WiFi::WLAN_INTF_OPCODE,
    ) -> Option<u32> {
        let buf = self.query_raw(guid, opcode)?;
        if buf.size < size_of::<u32>() {
            return None;
        }
        // SAFETY: `buf.ptr` tem pelo menos 4 bytes válidos.
        Some(unsafe { std::ptr::read_unaligned(buf.ptr.cast::<u32>()) })
    }

    fn bss_frequency_khz(
        &self,
        guid: &GUID,
        ssid: &windows::Win32::NetworkManagement::WiFi::DOT11_SSID,
        bss_type: windows::Win32::NetworkManagement::WiFi::DOT11_BSS_TYPE,
        security: bool,
        bssid: &[u8; 6],
    ) -> Option<u32> {
        let mut list_ptr: *mut WLAN_BSS_LIST = std::ptr::null_mut();
        // SAFETY: handle e ponteiros locais válidos; lista devolvida liberada por `WlanBuf`.
        let r = unsafe {
            WlanGetNetworkBssList(
                self.0,
                guid,
                Some(ssid),
                bss_type,
                security,
                None,
                &raw mut list_ptr,
            )
        };
        if r != 0 || list_ptr.is_null() {
            return None;
        }
        let _guard = WlanBuf {
            ptr: list_ptr.cast(),
            size: 0,
        };
        // SAFETY: lista válida até `_guard` soltar; `dwNumberOfItems` entradas em `wlanBssEntries`.
        let entries = unsafe {
            std::slice::from_raw_parts(
                (&raw const (*list_ptr).wlanBssEntries).cast::<WLAN_BSS_ENTRY>(),
                (*list_ptr).dwNumberOfItems as usize,
            )
        };
        entries
            .iter()
            .find(|e| &e.dot11Bssid == bssid)
            .map(|e| e.ulChCenterFrequency)
            .filter(|&f| f > 0)
    }
}

impl Drop for WlanClient {
    fn drop(&mut self) {
        // SAFETY: handle aberto por `WlanOpenHandle` e fechado uma única vez.
        unsafe {
            let _ = WlanCloseHandle(self.0, None);
        }
    }
}

/// Memória alocada pela `wlanapi.dll`; liberada com `WlanFreeMemory` no Drop.
struct WlanBuf {
    ptr: *mut c_void,
    size: usize,
}

impl Drop for WlanBuf {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            // SAFETY: ponteiro devolvido por `WlanQueryInterface`/`WlanGetNetworkBssList`.
            unsafe { WlanFreeMemory(self.ptr) };
        }
    }
}

fn band_from_khz(khz: u32) -> Option<&'static str> {
    match khz {
        2_400_000..=2_500_000 => Some("2.4 GHz"),
        5_000_000..=5_900_000 => Some("5 GHz"),
        5_925_000..=7_125_000 => Some("6 GHz"),
        _ => None,
    }
}

fn band_from_channel(ch: u32) -> Option<&'static str> {
    match ch {
        1..=14 => Some("2.4 GHz"),
        32..=177 => Some("5 GHz"),
        _ => None,
    }
}

/// Padrão Wi-Fi a partir de `DOT11_PHY_TYPE` (wlantypes.h) e da banda (6 GHz em HE = Wi-Fi 6E).
fn wifi_standard(phy: i32, band: Option<&str>) -> &'static str {
    match phy {
        4 => "802.11a",
        5 => "802.11b",
        6 => "802.11g",
        7 => "Wi-Fi 4",
        8 => "Wi-Fi 5",
        9 => "802.11ad",
        10 if band == Some("6 GHz") => "Wi-Fi 6E",
        10 => "Wi-Fi 6",
        11 => "Wi-Fi 7",
        _ => "Wi-Fi",
    }
}

/// Segurança a partir de `DOT11_AUTH_ALGORITHM` (wlantypes.h).
fn wifi_security(auth: i32, enabled: bool) -> &'static str {
    if !enabled {
        return "Open";
    }
    match auth {
        1 | 2 => "WEP",
        3..=5 => "WPA",
        6 => "WPA2-Ent",
        7 => "WPA2",
        8 | 11 => "WPA3-Ent",
        9 => "WPA3",
        10 => "OWE",
        _ => "Secured",
    }
}

pub struct NetCollector {
    nics: Vec<Known>,
    /// Aberto sob demanda só quando há interface Wi-Fi (zero custo em máquinas só Ethernet).
    wlan: Option<WlanClient>,
    discovered: Option<Instant>,
    error: Option<String>,
}

/// Interface física de rede de dados (descarta virtuais, filtros, loopback, túneis).
fn is_physical(row: &MIB_IF_ROW2) -> bool {
    let flags = row.InterfaceAndOperStatusFlags._bitfield;
    flags & HARDWARE_INTERFACE != 0
        && flags & FILTER_INTERFACE == 0
        && (row.Type == IF_TYPE_ETHERNET_CSMACD || row.Type == IF_TYPE_IEEE80211)
}

/// LUID da interface como inteiro.
fn luid(row: &MIB_IF_ROW2) -> u64 {
    // SAFETY: NET_LUID_LH é uma união de 64 bits sem bytes de preenchimento; todo padrão de bits
    // é um u64 válido.
    unsafe { row.InterfaceLuid.Value }
}

/// bit/s entre duas leituras de octetos (contadores de 64 bits; volta = sem taxa).
fn rate(prev: u64, now: u64, dt: Duration) -> Option<f64> {
    let d = now.checked_sub(prev)?;
    let s = dt.as_secs_f64();
    (s > 0.0).then(|| d as f64 * 8.0 / s)
}

impl NetCollector {
    pub fn new() -> Self {
        let mut me = Self {
            nics: Vec::new(),
            wlan: None,
            discovered: None,
            error: None,
        };
        me.discover();
        me
    }

    fn discover(&mut self) {
        self.discovered = Some(Instant::now());
        let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
        // SAFETY: `table` recebe uma tabela alocada pelo sistema, liberada abaixo.
        let r = unsafe { GetIfTable2(&raw mut table) };
        if r.is_err() || table.is_null() {
            self.error = Some(format!("GetIfTable2: error {}", r.0));
            return;
        }
        // Libera a tabela também se algo abaixo entrar em pânico (catch_unwind do coletor).
        struct Table(*mut MIB_IF_TABLE2);
        impl Drop for Table {
            fn drop(&mut self) {
                // SAFETY: tabela devolvida por GetIfTable2, liberada uma única vez.
                unsafe { FreeMibTable(self.0.cast()) };
            }
        }
        let _guard = Table(table);
        // SAFETY: tabela válida até o guard soltar; `NumEntries` linhas a partir de `Table`.
        let rows = unsafe {
            std::slice::from_raw_parts(
                (&raw const (*table).Table).cast::<MIB_IF_ROW2>(),
                (*table).NumEntries as usize,
            )
        };
        let mut found: Vec<Known> = rows
            .iter()
            .filter(|r| is_physical(r))
            .map(|r| {
                let prev = self.nics.iter().find(|k| luid(&k.row) == luid(r));
                Known {
                    row: Box::new(*r),
                    alias: from_wide(&r.Alias),
                    description: from_wide(&r.Description),
                    last: prev.and_then(|k| k.last),
                    wifi_band: prev.and_then(|k| k.wifi_band),
                    wifi_cache: prev.and_then(|k| k.wifi_cache.clone()),
                }
            })
            .collect();
        found.sort_by(|a, b| a.alias.cmp(&b.alias));
        let has_wifi = found.iter().any(|k| k.row.Type == IF_TYPE_IEEE80211);
        if has_wifi && self.wlan.is_none() {
            self.wlan = WlanClient::open();
        } else if !has_wifi {
            self.wlan = None;
        }
        self.nics = found;
        self.error = None;
    }

    pub fn read(&mut self) -> Metric<Vec<Nic>> {
        if self.discovered.is_none_or(|t| t.elapsed() >= REDISCOVER) {
            self.discover();
        }
        if let Some(e) = &self.error {
            return fail(e.clone());
        }
        if self.nics.is_empty() {
            return fail("no physical network interface");
        }
        let mut out = Vec::with_capacity(self.nics.len());
        let mut lost = false;
        for k in &mut self.nics {
            // SAFETY: linha própria com InterfaceLuid preenchido (chave da consulta).
            let r = unsafe { GetIfEntry2(&raw mut *k.row) };
            let now = Instant::now();
            if r.is_err() {
                lost = true;
                out.push(Nic {
                    alias: k.alias.clone(),
                    description: k.description.clone(),
                    link: fail(format!("GetIfEntry2: error {}", r.0)),
                    send: fail("interface disappeared"),
                    recv: fail("interface disappeared"),
                    errors: fail("interface disappeared"),
                    wifi: None,
                });
                continue;
            }
            let (rx, tx) = (k.row.InOctets, k.row.OutOctets);
            let prev = k.last.replace((now, rx, tx));
            let connected = k.row.MediaConnectState == MediaConnectStateConnected;
            let wifi = if connected && k.row.Type == IF_TYPE_IEEE80211 {
                if let Some((at, cached)) = &k.wifi_cache
                    && now.saturating_duration_since(*at) < WIFI_REFRESH
                {
                    cached.clone()
                } else {
                    let fresh = self
                        .wlan
                        .as_ref()
                        .and_then(|w| w.query_wifi(&k.row.InterfaceGuid, &mut k.wifi_band));
                    k.wifi_cache = Some((now, fresh.clone()));
                    fresh
                }
            } else {
                k.wifi_band = None;
                k.wifi_cache = None;
                None
            };
            let taxa = |f: fn(&(Instant, u64, u64)) -> u64, cur: u64| -> Metric<f64> {
                match prev {
                    None => fail("waiting for a second sample"),
                    Some(p) => rate(f(&p), cur, now - p.0)
                        .map_or_else(|| fail("counter went backwards (interface reset)"), Ok),
                }
            };
            out.push(Nic {
                alias: k.alias.clone(),
                description: k.description.clone(),
                link: match (connected, k.row.ReceiveLinkSpeed) {
                    (false, _) => neutral("disconnected"),
                    (true, LINK_SPEED_UNKNOWN) => fail("link speed unknown"),
                    (true, speed) => Ok(speed),
                },
                send: taxa(|p| p.2, tx),
                recv: taxa(|p| p.1, rx),
                // Só erros (pacote com defeito); descartes são comuns (filtros, protocolos
                // desconhecidos) e não indicam problema.
                errors: Ok((k.row.InErrors, k.row.OutErrors)),
                wifi,
            });
        }
        if lost {
            // Interface removida ou reiniciada: a próxima coleta redescobre.
            self.discovered = None;
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn taxa_em_bits() {
        assert_eq!(rate(1000, 2000, Duration::from_secs(2)), Some(4000.0));
        assert_eq!(rate(2000, 1000, Duration::from_secs(1)), None);
        assert_eq!(rate(0, 10, Duration::ZERO), None);
    }

    #[test]
    fn decodifica_banda_padrao_e_seguranca_wifi() {
        assert_eq!(band_from_khz(2_437_000), Some("2.4 GHz"));
        assert_eq!(band_from_khz(5_745_000), Some("5 GHz"));
        assert_eq!(band_from_khz(6_115_000), Some("6 GHz"));
        assert_eq!(band_from_channel(6), Some("2.4 GHz"));
        assert_eq!(band_from_channel(149), Some("5 GHz"));
        assert_eq!(wifi_standard(8, Some("5 GHz")), "Wi-Fi 5");
        assert_eq!(wifi_standard(10, Some("5 GHz")), "Wi-Fi 6");
        assert_eq!(wifi_standard(10, Some("6 GHz")), "Wi-Fi 6E");
        assert_eq!(wifi_standard(11, Some("6 GHz")), "Wi-Fi 7");
        assert_eq!(wifi_security(7, true), "WPA2");
        assert_eq!(wifi_security(9, true), "WPA3");
        assert_eq!(wifi_security(1, false), "Open");
    }
}
