//! El MT7663 por SDIO. Antes del firmware los registros se leen por el buzón de
//! la tarjeta; después, con órdenes al MCU. Todo se escribe en una sola cola y se
//! cuenta contra las páginas que el chip va soltando.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::buses::sdio::AparatoSdio;
use controlador::familias::wifi::ErrorTx;
use controlador::{Avisos, Causa, Fallo, espera};
use mediatek_wifi::bytes;
use mediatek_wifi::mcu::{self, Generacion, Mensajero, Orden};
use mediatek_wifi::registros::Bus;
use mediatek_wifi::sdio::{
    Funcion, WHCR, WHIER, WHISR, WHLPCR, WHLPCR_DRIVER_OWN, WHLPCR_FW_OWN_REQ_CLR, WHLPCR_FW_OWN_REQ_SET, WHLPCR_INT_EN_CLR, WHLPCR_INT_EN_SET, WRDR0,
    WTDR1,
};

use super::enlace::descriptor_largo;
use super::regs as r;
use super::tarjeta::{self, DatosEnvio, Llegada};

const AVISO: u32 = 1;
const BLOQUE: usize = 512;
/// El estado de la interrupción: causas, 8 palabras de páginas soltadas, cuántas
/// tramas y sus largos en las dos colas, y dos buzones.
const ESTADO: usize = 112;
/// Hasta 16 tramas por lectura (el borrado del estado es al leerlo).
const WHCR_TRAMAS_16: u32 = 16 << 8;
/// Envíos hechos y la primera cola de recepción.
const WHIER_USADAS: u32 = 0x3;
const PAGINA: u32 = 128;
/// La orden de registros del MCU.
const CE_REGISTRO: u8 = 0xc0;
/// Dónde viene `{dirección, valor}` en su respuesta.
const CUERPO: usize = mcu::CABECERA_EVENTO_1;
const PENDIENTES: usize = 1024;

#[derive(Default)]
struct Cupo {
    datos: u32,
    ordenes: u32,
    descriptores: u32,
    deficit: u32,
}

pub struct Tarjeta7663 {
    f: Funcion,
    /// El firmware corre: registros y cupo van por él.
    corriendo: bool,
    cupo: Cupo,
    pendientes: VecDeque<Vec<u8>>,
    secuencia: u8,
    esperando: u8,
}

impl Tarjeta7663 {
    pub fn abrir(a: Box<dyn AparatoSdio>, avisos: &Avisos) -> Result<Tarjeta7663, Fallo> {
        a.habilitar(1000).map_err(|f| f.en("encender la función SDIO"))?;
        let mut t = Tarjeta7663 {
            f: Funcion::nueva(a),
            corriendo: false,
            cupo: Cupo::default(),
            pendientes: VecDeque::new(),
            secuencia: 0,
            esperando: 0,
        };
        t.tomar()?;
        t.f.a.fijar_bloque(BLOQUE as u16)?;
        t.f.a.vincular_interrupcion(avisos, AVISO)?;
        t.configurar()?;
        let chip = t.leer(r::MAPA_7663_USB.hw + r::HW_CHIPID);
        if chip == u32::MAX || chip == 0 {
            return Err(Fallo::ausente("el chip no contesta a la lectura de su identificador"));
        }
        Ok(t)
    }

    fn tomar(&mut self) -> Result<(), Fallo> {
        self.f.escribir(WHLPCR, WHLPCR_INT_EN_CLR | WHLPCR_FW_OWN_REQ_CLR);
        self.f.sondear(1_000_000, WHLPCR, WHLPCR_DRIVER_OWN, WHLPCR_DRIVER_OWN, "el chip no se entrega al sistema")
    }

    fn configurar(&mut self) -> Result<(), Fallo> {
        self.f.escribir(WHLPCR, WHLPCR_INT_EN_SET);
        self.f.escribir(WHIER, WHIER_USADAS);
        self.f.escribir(WHCR, WHCR_TRAMAS_16);
        match self.f.fallo.clone() {
            Some(f) if self.f.a.ausente() => Err(Fallo::nuevo(Causa::Ausente, f)),
            _ => Ok(()),
        }
    }

    pub fn preparar(&mut self) -> Result<(), Fallo> {
        self.pendientes.clear();
        self.esperando = 0;
        self.corriendo = false;
        self.cupo = Cupo::default();
        self.tomar()?;
        self.configurar()
    }

    /// El firmware acaba de arrancar: se lee el reparto de páginas (todavía por
    /// el buzón) y desde aquí todo va por él.
    pub fn firmware_listo(&mut self) -> Result<(), Fallo> {
        let datos = self.f.buzon(r::PSE_HIF0, None);
        let ordenes = self.f.buzon(r::PSE_HIF1, None);
        let descriptores = self.f.buzon(r::PLE_HIF0, None);
        let cuenta = self.f.buzon(r::PP_TXDWCNT, None);
        if [datos, ordenes, descriptores, cuenta].contains(&u32::MAX) {
            return Err(Fallo::protocolo("no se pudo leer el reparto de páginas del chip"));
        }
        self.cupo = Cupo { datos: datos & 0xfff, ordenes: ordenes & 0xfff, descriptores: descriptores & 0xfff, deficit: (cuenta >> 8 & 0xff) << 2 };
        self.corriendo = true;
        Ok(())
    }

    fn orden_de_registro(&mut self, consulta: bool, registro: u32, valor: u32) -> Result<u8, Fallo> {
        // Secuencias aparte de las de `Mcu`: la respuesta se reconoce también por
        // el registro.
        self.secuencia = if self.secuencia >= 15 { 1 } else { self.secuencia + 1 };
        let mut cuerpo = [0u8; 8];
        cuerpo[..4].copy_from_slice(&registro.to_le_bytes());
        cuerpo[4..].copy_from_slice(&valor.to_le_bytes());
        let orden = if consulta { Orden::CeConsulta(CE_REGISTRO) } else { Orden::Ce(CE_REGISTRO) };
        let m = mcu::armar(Generacion::Connac1, orden, self.secuencia, &cuerpo);
        self.mandar_mcu(m, false)?;
        Ok(self.secuencia)
    }

    fn leer_por_mcu(&mut self, registro: u32) -> Result<u32, Fallo> {
        let s = self.orden_de_registro(true, registro, 0)?;
        let mut valor = None;
        espera::hasta(mcu::PLAZO, || {
            self.sondear();
            let de_esta = |p: &Vec<u8>| {
                tarjeta::clase(p) == Some(tarjeta::CLASE_EVENTO)
                    && mcu::leer_evento(Generacion::Connac1, p).is_some_and(|e| e.secuencia == s)
                    && bytes::le32(p, CUERPO) == Some(registro)
            };
            if let Some(i) = self.pendientes.iter().position(de_esta) {
                valor = self.pendientes.remove(i).and_then(|p| bytes::le32(&p, CUERPO + 4));
            }
            valor.is_some() || self.f.a.ausente()
        });
        valor.ok_or_else(|| Fallo::plazo("el firmware no contestó la lectura de un registro"))
    }

    /// Lee el estado, repone el cupo y trae lo llegado. Devuelve si trajo algo.
    fn sondear(&mut self) -> bool {
        let mut e = [0u8; ESTADO];
        if let Err(f) = self.f.a.leer(WHISR, &mut e, true) {
            self.f.anotar(f);
            return false;
        }
        let palabra = |n: usize| bytes::le32(&e, 4 + n * 4).unwrap_or(0);
        let (d0, d1, d2, d3, d4) = (palabra(0), palabra(1), palabra(2), palabra(3), palabra(4));
        let (bajo, alto) = (|v: u32| v & 0xffff, |v: u32| v >> 16);
        self.cupo.datos = self.cupo.datos.saturating_add(bajo(d0) + alto(d0) + bajo(d1) + alto(d1));
        self.cupo.ordenes = self.cupo.ordenes.saturating_add(bajo(d2));
        self.cupo.descriptores = self.cupo.descriptores.saturating_add(alto(d2) + bajo(d3) + alto(d3) + bajo(d4));

        let mut trajo = false;
        for (cola, cuantos, largos) in [(0u32, 36usize, 40usize), (1, 38, 72)] {
            let n = bytes::le16(&e, cuantos).unwrap_or(0);
            if n == 0 {
                continue;
            }
            if n > 16 {
                self.f.anotar(Fallo::protocolo("la tarjeta anuncia más tramas de las que caben"));
                continue;
            }
            let mut total = 0usize;
            for i in 0..usize::from(n) {
                let largo = usize::from(bytes::le16(&e, largos + i * 2).unwrap_or(0));
                total += (largo + 4).next_multiple_of(4);
            }
            let total = if total > BLOQUE { total.next_multiple_of(BLOQUE) } else { total };
            let mut b = alloc::vec![0u8; total];
            if let Err(f) = self.f.a.leer(WRDR0 + cola * 4, &mut b, true) {
                self.f.anotar(f);
                continue;
            }
            let mut o = 0usize;
            for _ in 0..n {
                let Some(largo) = bytes::le16(&b, o).map(usize::from) else { break };
                let Some(p) = o.checked_add(largo).and_then(|fin| b.get(o..fin)).filter(|p| !p.is_empty()) else { break };
                if self.pendientes.len() < PENDIENTES {
                    self.pendientes.push_back(p.to_vec());
                    trajo = true;
                } else {
                    self.f.errores = self.f.errores.saturating_add(1);
                }
                o += (largo + 4).next_multiple_of(4);
            }
        }
        trajo
    }

    /// Los datos, el relleno y cuatro ceros; antes del firmware, bloques enteros.
    fn escribir_paquete(&mut self, partes: &[&[u8]]) -> Result<(), Fallo> {
        let largo: usize = partes.iter().map(|p| p.len()).sum();
        let mut v = Vec::with_capacity(largo + BLOQUE + 8);
        for p in partes {
            v.extend_from_slice(p);
        }
        v.resize(v.len().next_multiple_of(4) + 4, 0);
        if !self.corriendo || v.len() > BLOQUE {
            v.resize(v.len().next_multiple_of(BLOQUE), 0);
        }
        let r = self.f.a.escribir(WTDR1, &v, true);
        if let Err(f) = &r {
            self.f.errores = self.f.errores.saturating_add(1);
            self.f.fallo = Some(format!("{}", f));
        }
        r
    }

    fn paginas(&self, largo: usize) -> u32 {
        (largo as u32).saturating_add(self.cupo.deficit).div_ceil(PAGINA)
    }

    pub fn transmitir(&mut self, txd: &[u32; 8], trama: &[u8], datos: &DatosEnvio) -> Result<(), ErrorTx> {
        if self.f.a.ausente() {
            return Err(ErrorTx::Ausente);
        }
        if trama.len() > 0x2000 || trama.len() < 10 {
            return Err(ErrorTx::Medida);
        }
        let paginas = self.paginas(trama.len() + 64);
        if self.cupo.datos < paginas || self.cupo.descriptores == 0 {
            self.esperando |= 1 << datos.acceso as u8;
            return Err(ErrorTx::ColaLlena);
        }
        let d = descriptor_largo(txd, trama.len());
        if self.escribir_paquete(&[&d, trama]).is_err() {
            return Err(if self.f.a.ausente() { ErrorTx::Ausente } else { ErrorTx::ColaLlena });
        }
        self.cupo.datos -= paginas;
        self.cupo.descriptores -= 1;
        Ok(())
    }

    pub fn recoger(&mut self) -> Llegada {
        let mut l = Llegada::default();
        self.f.escribir(WHLPCR, WHLPCR_INT_EN_CLR);
        // Un tope de vueltas: una tarjeta trabada no debe retener el hilo; lo
        // que quede vuelve a avisar al abrir las interrupciones.
        for _ in 0..16 {
            if !self.sondear() {
                break;
            }
        }
        l.paquetes.extend(self.pendientes.drain(..));
        if self.cupo.datos > 0 && self.cupo.descriptores > 0 {
            l.hay_lugar = core::mem::take(&mut self.esperando);
        }
        self.f.escribir(WHLPCR, WHLPCR_INT_EN_SET);
        if let Err(f) = self.f.a.confirmar_interrupcion() {
            self.f.anotar(f);
        }
        l
    }

    pub fn detener(&mut self) {
        self.f.escribir(WHLPCR, WHLPCR_INT_EN_CLR);
    }

    /// Con corriente y el chip devuelto al firmware.
    pub fn dormir(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        self.f.escribir(WHLPCR, WHLPCR_INT_EN_CLR);
        if let Err(f) = self.f.a.mantener_encendida(true) {
            notas.push(format!("la tarjeta perderá la corriente al dormir: {}", f));
        }
        self.f.escribir(WHLPCR, WHLPCR_FW_OWN_REQ_SET);
        if let Err(f) = self.f.sondear(1_000_000, WHLPCR, WHLPCR_DRIVER_OWN, 0, "el chip no vuelve al firmware") {
            notas.push(format!("{}", f));
        }
        notas
    }

    pub fn despertar(&mut self) -> Result<(), Fallo> {
        if self.f.a.ausente() {
            return Err(Fallo::nuevo(Causa::Ausente, "la tarjeta ya no está"));
        }
        self.tomar()?;
        self.configurar()
    }

    pub fn presente(&mut self) -> bool {
        !self.f.a.ausente()
    }

    pub fn resumen(&self) -> String {
        format!(
            "MT7663 por SDIO; errores {}, páginas libres {}{}",
            self.f.errores,
            self.cupo.datos,
            self.f.fallo.as_ref().map(|f| format!("; último fallo: {}", f)).unwrap_or_default()
        )
    }
}

impl Bus for Tarjeta7663 {
    fn leer(&mut self, registro: u32) -> u32 {
        if !self.corriendo {
            return self.f.buzon(registro, None);
        }
        match self.leer_por_mcu(registro) {
            Ok(v) => v,
            Err(f) => {
                self.f.anotar(f);
                u32::MAX
            }
        }
    }

    fn escribir(&mut self, registro: u32, valor: u32) {
        if !self.corriendo {
            self.f.buzon(registro, Some(valor));
        } else if let Err(f) = self.orden_de_registro(false, registro, valor) {
            self.f.anotar(f);
        }
    }

    fn ausente(&self) -> bool {
        self.f.a.ausente()
    }

    fn fallo(&self) -> Option<String> {
        self.f.fallo.clone()
    }
}

impl Mensajero for Tarjeta7663 {
    fn mandar_mcu(&mut self, mensaje: Vec<u8>, _descarga: bool) -> Result<(), Fallo> {
        if self.corriendo {
            // Cuenta en el cupo de órdenes; si no queda, se espera a que suelte.
            let paginas = self.paginas(mensaje.len());
            let hay = espera::hasta(100_000, || {
                if self.cupo.ordenes < paginas {
                    self.sondear();
                }
                self.cupo.ordenes >= paginas || self.f.a.ausente()
            });
            if !hay {
                return Err(Fallo::plazo("lugar para una orden al MCU en la tarjeta"));
            }
            self.cupo.ordenes = self.cupo.ordenes.saturating_sub(paginas);
        }
        self.escribir_paquete(&[&mensaje])
    }

    fn evento_mcu(&mut self, plazo_us: u64) -> Result<Option<Vec<u8>>, Fallo> {
        let mut hallado = None;
        espera::hasta(plazo_us, || {
            self.sondear();
            if let Some(i) = self.pendientes.iter().position(|p| tarjeta::clase(p) == Some(tarjeta::CLASE_EVENTO)) {
                hallado = self.pendientes.remove(i);
            }
            hallado.is_some() || self.f.a.ausente()
        });
        if hallado.is_none() && self.f.a.ausente() {
            return Err(Fallo::nuevo(Causa::Ausente, "la tarjeta se sacó"));
        }
        Ok(hallado)
    }
}
