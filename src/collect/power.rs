//! Bateria e fonte de energia (notebooks): `GetSystemPowerStatus` + `CallNtPowerInformation`
//! (`SystemBatteryState`). Em desktops sem bateria devolve `Ok(None)` (nada aparece na interface).
//! Leitura em cache de 5 s para custo praticamente zero na thread rápida.

use std::ffi::c_void;
use std::time::{Duration, Instant};

use windows::Win32::System::Power::{
    CallNtPowerInformation, GetSystemPowerStatus, SYSTEM_BATTERY_STATE, SYSTEM_POWER_STATUS,
    SystemBatteryState,
};

use crate::model::{Battery, Metric, fail};

/// Intervalo entre consultas ao subsistema de energia (bateria muda devagar).
const REFRESH: Duration = Duration::from_secs(5);

/// Bit de `BatteryFlag`: sistema sem bateria (desktop).
const BATTERY_FLAG_NO_BATTERY: u8 = 128;
/// Bit de `BatteryFlag`: carregando.
const BATTERY_FLAG_CHARGING: u8 = 8;

/// Decodifica `SYSTEM_POWER_STATUS` e um `SYSTEM_BATTERY_STATE` opcional (separado para teste).
fn decode_power(
    status: &SYSTEM_POWER_STATUS,
    state: Option<&SYSTEM_BATTERY_STATE>,
) -> Option<Battery> {
    let has_battery_status =
        status.BatteryFlag != 255 && (status.BatteryFlag & BATTERY_FLAG_NO_BATTERY) == 0;
    let has_battery_state = state.is_some_and(|s| s.BatteryPresent);
    if !has_battery_status && !has_battery_state {
        return None;
    }

    let ac_online = match status.ACLineStatus {
        1 => true,
        0 => false,
        _ => state.is_some_and(|s| s.AcOnLine),
    };
    let charging = state.map_or(
        status.BatteryFlag != 255 && (status.BatteryFlag & BATTERY_FLAG_CHARGING) != 0,
        |s| s.Charging,
    );
    let discharging = state.map_or(!ac_online && !charging, |s| s.Discharging);

    let percent = if status.BatteryLifePercent <= 100 {
        Some(status.BatteryLifePercent)
    } else {
        state.and_then(|s| {
            (s.MaxCapacity > 0).then(|| {
                ((u64::from(s.RemainingCapacity) * 100) / u64::from(s.MaxCapacity)).min(100) as u8
            })
        })
    };

    // `Rate` em `SYSTEM_BATTERY_STATE` é um `LONG` (i32) em mW com sinal, embalado em u32 no binding:
    // positivo = carregando, negativo = descarregando, `0` ou `i32::MIN` = não informado.
    let rate_w = state.and_then(|s| {
        let mw = s.Rate as i32;
        if mw == 0 || mw == i32::MIN {
            return None;
        }
        let w = f64::from(mw) / 1000.0;
        (w.abs() >= 0.1 && w.abs() <= 500.0).then_some(w)
    });

    // Tempo restante só faz sentido descarregando (na tomada o Windows às vezes informa lixo).
    let remaining_secs = if discharging {
        let from_status = (status.BatteryLifeTime != u32::MAX && status.BatteryLifeTime > 0)
            .then_some(status.BatteryLifeTime);
        let from_state = state.and_then(|s| {
            (s.EstimatedTime != u32::MAX && s.EstimatedTime > 0).then_some(s.EstimatedTime)
        });
        from_status.or(from_state)
    } else {
        None
    };

    Some(Battery {
        ac_online,
        percent,
        charging,
        discharging,
        rate_w,
        remaining_secs,
    })
}

fn read_live() -> Metric<Option<Battery>> {
    let mut status = SYSTEM_POWER_STATUS::default();
    // SAFETY: ponteiro local válido para `SYSTEM_POWER_STATUS`.
    if let Err(e) = unsafe { GetSystemPowerStatus(&raw mut status) } {
        return fail(format!("GetSystemPowerStatus: {e}"));
    }
    let mut state = SYSTEM_BATTERY_STATE::default();
    // SAFETY: `state` é um buffer local com o tamanho exato exigido por `SystemBatteryState`.
    let nt = unsafe {
        CallNtPowerInformation(
            SystemBatteryState,
            None,
            0,
            Some((&raw mut state).cast::<c_void>()),
            size_of::<SYSTEM_BATTERY_STATE>() as u32,
        )
    };
    let state_ref = (nt.0 == 0).then_some(&state);
    Ok(decode_power(&status, state_ref))
}

pub struct BatteryCollector {
    cache: Option<(Instant, Metric<Option<Battery>>)>,
}

impl BatteryCollector {
    pub fn new() -> Self {
        Self { cache: None }
    }

    pub fn read(&mut self) -> Metric<Option<Battery>> {
        let now = Instant::now();
        if let Some((at, cached)) = &self.cache
            && now.saturating_duration_since(*at) < REFRESH
        {
            return cached.clone();
        }
        let fresh = read_live();
        self.cache = Some((now, fresh.clone()));
        fresh
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_sem_bateria_retorna_none() {
        let status = SYSTEM_POWER_STATUS {
            ACLineStatus: 1,
            BatteryFlag: BATTERY_FLAG_NO_BATTERY,
            BatteryLifePercent: 255,
            BatteryLifeTime: u32::MAX,
            ..Default::default()
        };
        let state = SYSTEM_BATTERY_STATE {
            AcOnLine: true,
            BatteryPresent: false,
            ..Default::default()
        };
        assert_eq!(decode_power(&status, Some(&state)), None);
    }

    #[test]
    fn notebook_na_bateria_com_taxa_e_tempo() {
        let status = SYSTEM_POWER_STATUS {
            ACLineStatus: 0,
            BatteryFlag: 1,
            BatteryLifePercent: 82,
            BatteryLifeTime: 3 * 3600 + 10 * 60,
            ..Default::default()
        };
        let state = SYSTEM_BATTERY_STATE {
            AcOnLine: false,
            BatteryPresent: true,
            Discharging: true,
            Rate: (-14_250i32) as u32,
            EstimatedTime: 3 * 3600 + 10 * 60,
            ..Default::default()
        };
        let b = decode_power(&status, Some(&state)).expect("bateria presente");
        assert!(!b.ac_online);
        assert!(b.discharging);
        assert!(!b.charging);
        assert_eq!(b.percent, Some(82));
        assert!((b.rate_w.unwrap() - (-14.25)).abs() < 1e-6);
        assert_eq!(b.remaining_secs, Some(11_400));
    }

    #[test]
    fn notebook_no_ac_ignora_tempo_restante_e_taxa_sentinela() {
        let status = SYSTEM_POWER_STATUS {
            ACLineStatus: 1,
            BatteryFlag: BATTERY_FLAG_CHARGING,
            BatteryLifePercent: 96,
            BatteryLifeTime: 9999,
            ..Default::default()
        };
        let state = SYSTEM_BATTERY_STATE {
            AcOnLine: true,
            BatteryPresent: true,
            Charging: true,
            Rate: i32::MIN as u32,
            ..Default::default()
        };
        let b = decode_power(&status, Some(&state)).expect("bateria presente");
        assert!(b.ac_online);
        assert!(b.charging);
        assert_eq!(b.percent, Some(96));
        assert_eq!(b.rate_w, None);
        assert_eq!(b.remaining_secs, None);
    }
}
