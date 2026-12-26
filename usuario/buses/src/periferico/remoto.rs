//! El lado del programa: cada función abierta implementa el trait de su clase por
//! su canal. Al soltarla, el servicio la cierra.
//!
//! El servicio atiende un canal de a una operación. Lo que espera (leer, que
//! entre una tarjeta) se pide por tramos cortos para que otro hilo pueda, entre
//! tanto, escribir por el mismo canal.

use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::avisos::Avisos;
use controlador::familias::periferico::{
    ErroresSerie, EstadoParalelo, EstadoRanura, Etiqueta, InfoFido, InfoLector, InfoNfc, InfoParalelo, InfoSerie, LectorNfc,
    LectorTarjetas, LineasSerie, LlaveFido, ModoBits, ModoParalelo, ModoSerial, PedidoPin, Propiedad, ProtocoloTarjeta,
    PuertoParalelo, PuertoSerial, Rs485, Suelto, ValorSuelto,
};
use controlador::remoto::{EN_LINEA, Enlace, Escritor, PLAZO_CORTO_MS};
use controlador::{Con, Fallo};
use nv::tiempo::monotonico;

use super::codigo::*;

/// Lo que dura cada tramo de una espera.
const TRAMO_MS: u32 = 100;
/// Lo que se espera a una operación que el aparato contesta enseguida pero puede
/// tardar (programar un modo, grabar una EEPROM).
const LARGO_MS: u32 = 10_000;

/// Repite `paso` con tramos hasta que dé algo o venza `plazo_ms`.
fn por_tramos<T>(plazo_ms: u32, mut paso: impl FnMut(u32) -> Result<Option<T>, Fallo>) -> Result<Option<T>, Fallo> {
    let hasta = monotonico().saturating_add(i64::from(plazo_ms).saturating_mul(1_000_000));
    loop {
        let queda = (hasta.saturating_sub(monotonico()).max(0) / 1_000_000) as u64;
        let tramo = u32::try_from(queda).unwrap_or(u32::MAX).min(TRAMO_MS);
        if let Some(v) = paso(tramo)? {
            return Ok(Some(v));
        }
        if monotonico() >= hasta {
            return Ok(None);
        }
        // Deja pasar a quien espera el canal.
        nv::hilo::ceder();
    }
}

/// Lo común a todos: una operación y la forma de leer sus bytes.
struct Canal(Enlace);

impl Canal {
    fn pedir(&self, orden: u32, p: &Escritor, plazo_ms: u32) -> Result<controlador::remoto::Respuesta, Fallo> {
        self.0.pedir(orden, p, plazo_ms)
    }

    /// Los bytes de una respuesta de `Atendido::datos`.
    fn recoger(&self, r: controlador::remoto::Respuesta) -> Result<Vec<u8>, Fallo> {
        let mut l = r.lector();
        let largo = l.u32()? as usize;
        if largo <= EN_LINEA {
            return Ok(l.crudo(largo)?.to_vec());
        }
        let mut datos = controlador::remoto::ceros(largo)?;
        let n = self.0.leer(RECOGER, &mut Escritor::nuevo(), &mut datos, PLAZO_CORTO_MS)?;
        datos.truncate(n);
        Ok(datos)
    }
}

pub struct SerieRemota(Canal);
pub struct ParaleloRemoto(Canal);
pub struct TarjetasRemotas(Canal);
pub struct NfcRemoto(Canal);
pub struct FidoRemoto {
    canal: Canal,
    /// Para cancelar mientras `canal` está ocupado.
    nombre: String,
    aparte: crate::Cliente,
}
pub struct SueltoRemoto(Canal);

impl SerieRemota {
    pub(super) fn nuevo(enlace: Enlace) -> SerieRemota {
        SerieRemota(Canal(enlace))
    }
}
impl ParaleloRemoto {
    pub(super) fn nuevo(enlace: Enlace) -> ParaleloRemoto {
        ParaleloRemoto(Canal(enlace))
    }
}
impl TarjetasRemotas {
    pub(super) fn nuevo(enlace: Enlace) -> TarjetasRemotas {
        TarjetasRemotas(Canal(enlace))
    }
}
impl NfcRemoto {
    pub(super) fn nuevo(enlace: Enlace) -> NfcRemoto {
        NfcRemoto(Canal(enlace))
    }
}
impl FidoRemoto {
    pub(super) fn nuevo(enlace: Enlace, nombre: String, aparte: crate::Cliente) -> FidoRemoto {
        FidoRemoto { canal: Canal(enlace), nombre, aparte }
    }
}
impl SueltoRemoto {
    pub(super) fn nuevo(enlace: Enlace) -> SueltoRemoto {
        SueltoRemoto(Canal(enlace))
    }
}

fn con_plazo(ms: u32) -> Escritor {
    let mut p = Escritor::nuevo();
    p.u32(ms);
    p
}

fn con_byte(v: u8) -> Escritor {
    let mut p = Escritor::nuevo();
    p.u8(v);
    p
}

fn nada() -> Escritor {
    Escritor::nuevo()
}

impl PuertoSerial for SerieRemota {
    fn abrir(&self) -> Result<(), Fallo> {
        Ok(())
    }

    fn cerrar(&self) {}

    fn info(&self) -> InfoSerie {
        let r = self.0.pedir(serie::INFO, &nada(), PLAZO_CORTO_MS);
        r.and_then(|r| leer_info_serie(&mut r.lector())).unwrap_or_default()
    }

    fn modo(&self) -> ModoSerial {
        let r = self.0.pedir(serie::MODO, &nada(), PLAZO_CORTO_MS);
        r.and_then(|r| leer_modo(&mut r.lector())).unwrap_or_default()
    }

    fn fijar_modo(&self, modo: ModoSerial) -> Result<ModoSerial, Fallo> {
        let mut p = nada();
        poner_modo(&mut p, &modo);
        let r = self.0.pedir(serie::FIJAR_MODO, &p, LARGO_MS)?;
        leer_modo(&mut r.lector())
    }

    fn escribir(&self, datos: &[u8], plazo_ms: u32) -> Result<(), Fallo> {
        for parte in datos.chunks(controlador::remoto::MAX_ZONA) {
            self.0.0.escribir(serie::ESCRIBIR, &mut con_plazo(plazo_ms), parte, plazo_ms)?;
        }
        Ok(())
    }

    fn leer(&self, destino: &mut [u8], plazo_ms: u32) -> Result<usize, Fallo> {
        let largo = destino.len().min(controlador::remoto::MAX_ZONA);
        let n = por_tramos(plazo_ms, |tramo| {
            let n = self.0.0.leer(serie::LEER, &mut con_plazo(tramo), &mut destino[..largo], tramo)?;
            Ok((n != 0).then_some(n))
        })?;
        Ok(n.unwrap_or(0))
    }

    fn drenar(&self, plazo_ms: u32) -> Result<(), Fallo> {
        self.0.pedir(serie::DRENAR, &con_plazo(plazo_ms), plazo_ms).map(drop)
    }

    fn vaciar(&self, entrada: bool, salida: bool) -> Result<(), Fallo> {
        let mut p = nada();
        p.logico(entrada).logico(salida);
        self.0.pedir(serie::VACIAR, &p, PLAZO_CORTO_MS).map(drop)
    }

    fn fijar_dtr_rts(&self, dtr: bool, rts: bool) -> Result<(), Fallo> {
        let mut p = nada();
        p.logico(dtr).logico(rts);
        self.0.pedir(serie::DTR_RTS, &p, PLAZO_CORTO_MS).map(drop)
    }

    fn lineas(&self) -> Result<LineasSerie, Fallo> {
        leer_lineas(&mut self.0.pedir(serie::LINEAS, &nada(), PLAZO_CORTO_MS)?.lector())
    }

    fn corte(&self, ms: u32) -> Result<(), Fallo> {
        let mut p = nada();
        p.u32(ms);
        self.0.pedir(serie::CORTE, &p, PLAZO_CORTO_MS.saturating_add(ms)).map(drop)
    }

    fn errores(&self) -> ErroresSerie {
        let r = self.0.pedir(serie::ERRORES, &nada(), PLAZO_CORTO_MS);
        r.and_then(|r| leer_errores(&mut r.lector())).unwrap_or_default()
    }

    fn rs485(&self, modo: Option<Rs485>) -> Result<(), Fallo> {
        let mut p = nada();
        poner_rs485(&mut p, modo);
        self.0.pedir(serie::RS485, &p, PLAZO_CORTO_MS).map(drop)
    }

    fn latencia(&self, ms: u8) -> Result<(), Fallo> {
        self.0.pedir(serie::LATENCIA, &con_byte(ms), PLAZO_CORTO_MS).map(drop)
    }

    fn modo_bits(&self, modo: ModoBits, salidas: u8) -> Result<(), Fallo> {
        let mut p = nada();
        poner_modo_bits(&mut p, modo);
        p.u8(salidas);
        self.0.pedir(serie::MODO_BITS, &p, PLAZO_CORTO_MS).map(drop)
    }

    fn leer_pines(&self) -> Result<u32, Fallo> {
        self.0.pedir(serie::LEER_PINES, &nada(), PLAZO_CORTO_MS)?.lector().u32()
    }

    fn escribir_pines(&self, mascara: u32, valores: u32) -> Result<(), Fallo> {
        let mut p = nada();
        p.u32(mascara).u32(valores);
        self.0.pedir(serie::ESCRIBIR_PINES, &p, PLAZO_CORTO_MS).map(drop)
    }

    fn eeprom_leer(&self) -> Result<Vec<u8>, Fallo> {
        let r = self.0.pedir(serie::EEPROM_LEER, &nada(), LARGO_MS)?;
        self.0.recoger(r)
    }

    fn eeprom_escribir(&self, datos: &[u8]) -> Result<(), Fallo> {
        self.0.0.escribir(serie::EEPROM_ESCRIBIR, &mut nada(), datos, LARGO_MS).map(drop)
    }
}

impl PuertoParalelo for ParaleloRemoto {
    fn abrir(&self) -> Result<(), Fallo> {
        Ok(())
    }

    fn cerrar(&self) {}

    fn info(&self) -> InfoParalelo {
        let r = self.0.pedir(paralelo::INFO, &nada(), PLAZO_CORTO_MS);
        r.and_then(|r| leer_info_paralelo(&mut r.lector())).unwrap_or_default()
    }

    fn estado(&self) -> Result<EstadoParalelo, Fallo> {
        leer_estado_paralelo(&mut self.0.pedir(paralelo::ESTADO, &nada(), PLAZO_CORTO_MS)?.lector())
    }

    fn modo(&self) -> ModoParalelo {
        let r = self.0.pedir(paralelo::MODO, &nada(), PLAZO_CORTO_MS);
        r.and_then(|r| leer_modo_paralelo(&mut r.lector())).unwrap_or_default()
    }

    fn fijar_modo(&self, modo: ModoParalelo) -> Result<(), Fallo> {
        let mut p = nada();
        poner_modo_paralelo(&mut p, modo);
        self.0.pedir(paralelo::FIJAR_MODO, &p, LARGO_MS).map(drop)
    }

    fn identificacion(&self, plazo_ms: u32) -> Result<String, Fallo> {
        self.0.pedir(paralelo::IDENTIFICACION, &con_plazo(plazo_ms), plazo_ms)?.lector().texto()
    }

    fn escribir(&self, datos: &[u8], plazo_ms: u32) -> Result<usize, Fallo> {
        let parte = &datos[..datos.len().min(controlador::remoto::MAX_ZONA)];
        let r = self.0.0.escribir(paralelo::ESCRIBIR, &mut con_plazo(plazo_ms), parte, plazo_ms)?;
        Ok(r.lector().u64()? as usize)
    }

    fn leer(&self, destino: &mut [u8], plazo_ms: u32) -> Result<usize, Fallo> {
        let largo = destino.len().min(controlador::remoto::MAX_ZONA);
        self.0.0.leer(paralelo::LEER, &mut con_plazo(plazo_ms), &mut destino[..largo], plazo_ms)
    }

    fn direccion(&self, valor: u8, plazo_ms: u32) -> Result<(), Fallo> {
        let mut p = con_byte(valor);
        p.u32(plazo_ms);
        self.0.pedir(paralelo::DIRECCION, &p, plazo_ms).map(drop)
    }

    fn reiniciar(&self) -> Result<(), Fallo> {
        self.0.pedir(paralelo::REINICIAR, &nada(), PLAZO_CORTO_MS).map(drop)
    }
}

impl LectorTarjetas for TarjetasRemotas {
    fn info(&self) -> InfoLector {
        let r = self.0.pedir(tarjetas::INFO, &nada(), PLAZO_CORTO_MS);
        r.and_then(|r| leer_info_lector(&mut r.lector())).unwrap_or_default()
    }

    fn estado(&self, ranura: u8) -> Result<EstadoRanura, Fallo> {
        leer_ranura(&mut self.0.pedir(tarjetas::ESTADO, &con_byte(ranura), LARGO_MS)?.lector())
    }

    fn encender(&self, ranura: u8) -> Result<Vec<u8>, Fallo> {
        let r = self.0.pedir(tarjetas::ENCENDER, &con_byte(ranura), LARGO_MS)?;
        self.0.recoger(r)
    }

    fn apagar(&self, ranura: u8) -> Result<(), Fallo> {
        self.0.pedir(tarjetas::APAGAR, &con_byte(ranura), LARGO_MS).map(drop)
    }

    fn protocolo(&self, ranura: u8) -> Result<ProtocoloTarjeta, Fallo> {
        leer_protocolo(&mut self.0.pedir(tarjetas::PROTOCOLO, &con_byte(ranura), PLAZO_CORTO_MS)?.lector())
    }

    fn transmitir(&self, ranura: u8, apdu: &[u8], plazo_ms: u32) -> Result<Vec<u8>, Fallo> {
        let mut p = con_byte(ranura);
        p.u32(plazo_ms);
        let r = self.0.0.escribir(tarjetas::TRANSMITIR, &mut p, apdu, plazo_ms)?;
        self.0.recoger(r)
    }

    fn esperar_cambio(&self, plazo_ms: u32) -> Result<bool, Fallo> {
        let hubo = por_tramos(plazo_ms, |tramo| {
            let hay = self.0.pedir(tarjetas::ESPERAR, &con_plazo(tramo), tramo)?.lector().logico()?;
            Ok(hay.then_some(()))
        })?;
        Ok(hubo.is_some())
    }

    fn verificar_pin(&self, ranura: u8, pedido: &PedidoPin) -> Result<Vec<u8>, Fallo> {
        let mut p = con_byte(ranura);
        poner_pin(&mut p, pedido);
        let r = self.0.pedir(tarjetas::VERIFICAR_PIN, &p, u32::from(pedido.segundos).saturating_mul(1000).saturating_add(LARGO_MS))?;
        self.0.recoger(r)
    }

    fn modificar_pin(&self, ranura: u8, pedido: &PedidoPin) -> Result<Vec<u8>, Fallo> {
        let mut p = con_byte(ranura);
        poner_pin(&mut p, pedido);
        let plazo = u32::from(pedido.segundos).saturating_mul(3000).saturating_add(LARGO_MS);
        let r = self.0.pedir(tarjetas::MODIFICAR_PIN, &p, plazo)?;
        self.0.recoger(r)
    }

    fn orden_propia(&self, datos: &[u8], plazo_ms: u32) -> Result<Vec<u8>, Fallo> {
        let r = self.0.0.escribir(tarjetas::PROPIA, &mut con_plazo(plazo_ms), datos, plazo_ms)?;
        self.0.recoger(r)
    }
}

impl LectorNfc for NfcRemoto {
    fn info(&self) -> InfoNfc {
        let r = self.0.pedir(nfc::INFO, &nada(), PLAZO_CORTO_MS);
        r.and_then(|r| leer_info_nfc(&mut r.lector())).unwrap_or_default()
    }

    fn buscar(&self, plazo_ms: u32) -> Result<Option<Etiqueta>, Fallo> {
        leer_etiqueta(&mut self.0.pedir(nfc::BUSCAR, &con_plazo(plazo_ms), plazo_ms.saturating_add(LARGO_MS))?.lector())
    }

    fn intercambiar(&self, datos: &[u8], plazo_ms: u32) -> Result<Vec<u8>, Fallo> {
        let r = self.0.0.escribir(nfc::INTERCAMBIAR, &mut con_plazo(plazo_ms), datos, plazo_ms)?;
        self.0.recoger(r)
    }

    fn soltar(&self) -> Result<(), Fallo> {
        self.0.pedir(nfc::SOLTAR, &nada(), LARGO_MS).map(drop)
    }

    fn emular(&self, ndef: &[u8], plazo_ms: u32) -> Result<bool, Fallo> {
        let r = self.0.0.escribir(nfc::EMULAR, &mut con_plazo(plazo_ms), ndef, plazo_ms.saturating_add(LARGO_MS))?;
        r.lector().logico()
    }
}

impl LlaveFido for FidoRemoto {
    fn info(&self) -> InfoFido {
        let r = self.canal.pedir(fido::INFO, &nada(), PLAZO_CORTO_MS);
        r.and_then(|r| leer_info_fido(&mut r.lector())).unwrap_or_default()
    }

    fn intercambiar(&self, orden: u8, datos: &[u8], plazo_ms: u32) -> Result<Vec<u8>, Fallo> {
        let mut p = con_byte(orden);
        p.u32(plazo_ms);
        let r = self.canal.0.escribir(fido::INTERCAMBIAR, &mut p, datos, plazo_ms)?;
        self.canal.recoger(r)
    }

    fn cancelar(&self) -> Result<(), Fallo> {
        self.aparte.orden(&alloc::format!("periferico cancelar {}", self.nombre)).map(drop).con("periferico cancelar")
    }

    fn avisar_estado(&self, avisos: &Avisos, numero: u32) -> Result<(), Fallo> {
        self.canal.0.con_aviso(fido::AVISAR, &mut nada(), avisos, numero)
    }
}

impl Suelto for SueltoRemoto {
    fn nombre(&self) -> String {
        let r = self.0.pedir(otro::NOMBRE, &nada(), PLAZO_CORTO_MS);
        r.and_then(|r| r.lector().texto()).unwrap_or_default()
    }

    fn propiedades(&self) -> Vec<Propiedad> {
        let r = self.0.pedir(otro::PROPIEDADES, &nada(), LARGO_MS);
        r.and_then(|r| leer_propiedades(&mut r.lector())).unwrap_or_default()
    }

    fn leer(&self, propiedad: &str) -> Result<ValorSuelto, Fallo> {
        let mut p = nada();
        p.texto(propiedad);
        leer_valor(&mut self.0.pedir(otro::LEER, &p, LARGO_MS)?.lector())
    }

    fn escribir(&self, propiedad: &str, valor: &ValorSuelto) -> Result<(), Fallo> {
        let mut p = nada();
        p.texto(propiedad);
        poner_valor(&mut p, valor);
        self.0.pedir(otro::ESCRIBIR, &p, LARGO_MS).map(drop)
    }
}
