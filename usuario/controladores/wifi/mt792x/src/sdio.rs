//! El MT7921 y el MT7902 por SDIO. Antes del firmware los registros se leen por
//! un buzón de la tarjeta; después, con órdenes al MCU. Las tramas van por una
//! cola de escritura y se cuentan contra las páginas que el chip va soltando.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::buses::sdio::AparatoSdio;
use controlador::familias::wifi::{Acceso, ErrorTx};
use controlador::{Avisos, Causa, Fallo, espera};
use mediatek_wifi::bytes;
use mediatek_wifi::connac::{self, paquete};
use mediatek_wifi::mcu::{self, Generacion, Mensajero, Orden};
use mediatek_wifi::registros::{Bus, esperar};
use mediatek_wifi::sdio::{
    Funcion, WHCR, WHIER, WHISR, WHLPCR, WHLPCR_DRIVER_OWN, WHLPCR_FW_OWN_REQ_CLR, WHLPCR_FW_OWN_REQ_SET, WHLPCR_INT_EN_CLR, WHLPCR_INT_EN_SET, WRDR0,
    WSICR, WTDR1,
};

use crate::bus::{Llegada, Transporte};
use crate::regs;

const AVISO: u32 = 1;

// Registros de la función SDIO propios de este chip.
const D2HRM3R: u32 = 0x174;

const WHCR_W_INT_CLR_CTRL: u32 = 1 << 1;
const WHCR_WF_SYS_RSTB: [u32; 2] = [1 << 5, 1 << 6];
const WHCR_MAX_RX_LEN: u32 = 0x7f00;
const WHCR_WF_RST_DONE: u32 = 1 << 15;
/// Envíos hechos y las dos colas de recepción.
const WHIER_USADAS: u32 = 0x7;
const H2D_CLEAR_MAILBOX_ACK: u32 = 1 << 22;
const D2HRM3R_DRIVER_OWN: u32 = 1 << 0;

/// El bloque de estado de la interrupción: estado, 16 cuentas de páginas, los
/// largos de las dos colas y dos buzones.
const ESTADO: usize = 368;
const BLOQUE: usize = 512;
/// La orden de registros del MCU.
const CE_REGISTRO: u8 = 0xc0;
const PENDIENTES: usize = 1024;

const TIPO_DATOS: u32 = 1;
const TIPO_ORDEN: u32 = 2;
const TIPO_DESCARGA: u32 = 3;

/// Las páginas que quedan libres en el chip.
#[derive(Default)]
struct Cupo {
    paginas: u32,
    descriptores: u32,
    ordenes: u32,
    /// Lo dice el firmware al preguntarle sus capacidades.
    ordenes_max: u32,
    pagina: u32,
    deficit: u32,
}

pub struct TarjetaSd {
    f: Funcion,
    chip: (u16, u8),
    /// El firmware corre: registros y cupo van por él.
    corriendo: bool,
    cupo: Cupo,
    pendientes: VecDeque<Vec<u8>>,
    secuencia: u8,
    esperando: u8,
}

impl TarjetaSd {
    pub fn abrir(a: Box<dyn AparatoSdio>, avisos: &Avisos) -> Result<TarjetaSd, Fallo> {
        a.habilitar(1000).map_err(|f| f.en("encender la función SDIO"))?;
        let mut t = TarjetaSd {
            f: Funcion::nueva(a),
            chip: (0, 0),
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
        let chip = t.leer(regs::HW_CHIPID) as u16;
        if chip == 0xffff || chip == 0 {
            return Err(Fallo::ausente("el chip no contesta a la lectura de su identificador"));
        }
        let rev = t.leer(regs::HW_REV) as u8;
        t.chip = (chip, rev);
        Ok(t)
    }

    /// El sistema se hace dueño del chip.
    fn tomar(&mut self) -> Result<(), Fallo> {
        self.f.escribir(WHLPCR, WHLPCR_INT_EN_CLR | WHLPCR_FW_OWN_REQ_CLR);
        self.f.sondear(1_000_000, WHLPCR, WHLPCR_DRIVER_OWN, WHLPCR_DRIVER_OWN, "el chip no se entrega al sistema")?;
        if self.corriendo {
            self.f.sondear(1_000_000, D2HRM3R, D2HRM3R_DRIVER_OWN, D2HRM3R_DRIVER_OWN, "el firmware no confirma la entrega")?;
        }
        Ok(())
    }

    /// El chip vuelve al firmware, que puede dormirse.
    fn soltar(&mut self) -> Result<(), Fallo> {
        if self.corriendo {
            let listo = espera::hasta(1_000_000, || {
                let v = self.f.leer(D2HRM3R);
                if v != 0 {
                    self.f.escribir(WSICR, H2D_CLEAR_MAILBOX_ACK);
                }
                v & D2HRM3R_DRIVER_OWN == 0
            });
            if !listo {
                return Err(Fallo::plazo("el firmware no libera el buzón"));
            }
        }
        self.f.escribir(WHLPCR, WHLPCR_FW_OWN_REQ_SET);
        self.f.sondear(1_000_000, WHLPCR, WHLPCR_DRIVER_OWN, 0, "el chip no vuelve al firmware")
    }

    fn configurar(&mut self) -> Result<(), Fallo> {
        self.f.escribir(WHLPCR, WHLPCR_INT_EN_SET);
        self.f.escribir(WHIER, WHIER_USADAS);
        // El estado se borra al leerlo y sin límite de tramas por lectura.
        let v = self.f.leer(WHCR);
        self.f.escribir(WHCR, v & !(WHCR_MAX_RX_LEN | WHCR_W_INT_CLR_CTRL));
        match self.f.fallo.clone() {
            Some(f) if self.f.a.ausente() => Err(Fallo::nuevo(Causa::Ausente, f)),
            _ => Ok(()),
        }
    }

    /// Reinicia el subsistema Wi-Fi entero.
    fn reiniciar_radio(&mut self) -> Result<(), Fallo> {
        let v = self.f.leer(WHCR);
        self.f.escribir(WHCR, v & !WHCR_WF_SYS_RSTB[0]);
        espera::pausa_ms(50);
        let v = self.f.leer(WHCR);
        self.f.escribir(WHCR, v & !WHCR_WF_SYS_RSTB[1]);
        espera::pausa_ms(2);
        let v = self.f.leer(WHCR);
        self.f.escribir(WHCR, v | WHCR_WF_SYS_RSTB[0]);
        self.f.sondear(2_000_000, WHCR, WHCR_WF_RST_DONE, WHCR_WF_RST_DONE, "el subsistema Wi-Fi no terminó de reiniciarse")
    }

    /// Manda una orden de registro al firmware y devuelve su secuencia.
    fn orden_de_registro(&mut self, consulta: bool, registro: u32, valor: u32) -> Result<u8, Fallo> {
        self.secuencia = if self.secuencia >= 15 { 1 } else { self.secuencia + 1 };
        let mut cuerpo = [0u8; 8];
        cuerpo[..4].copy_from_slice(&registro.to_le_bytes());
        cuerpo[4..].copy_from_slice(&valor.to_le_bytes());
        let orden = if consulta { Orden::CeConsulta(CE_REGISTRO) } else { Orden::Ce(CE_REGISTRO) };
        let m = mcu::armar(Generacion::Connac2, orden, self.secuencia, &cuerpo);
        self.mandar_mcu(m, false)?;
        Ok(self.secuencia)
    }

    fn leer_por_mcu(&mut self, registro: u32) -> Result<u32, Fallo> {
        let s = self.orden_de_registro(true, registro, 0)?;
        let mut valor = None;
        espera::hasta(mcu::PLAZO, || {
            self.sondear();
            let de_esta = |p: &Vec<u8>| {
                connac::clase(p) == Some(paquete::EVENTO)
                    && mcu::leer_evento(Generacion::Connac2, p).is_some_and(|e| e.secuencia == s)
                    && bytes::le32(p, mcu::CABECERA_EVENTO) == Some(registro)
            };
            if let Some(i) = self.pendientes.iter().position(de_esta) {
                valor = self.pendientes.remove(i).and_then(|p| bytes::le32(&p, mcu::CABECERA_EVENTO + 4));
            }
            valor.is_some() || self.f.a.ausente()
        });
        valor.ok_or_else(|| Fallo::plazo("el firmware no contestó la lectura de un registro"))
    }

    fn guardar(&mut self, p: Vec<u8>) {
        if self.pendientes.len() < PENDIENTES {
            self.pendientes.push_back(p);
        } else {
            self.f.errores = self.f.errores.saturating_add(1);
        }
    }

    /// Lee el estado de la interrupción, repone el cupo y trae lo que haya
    /// llegado. Devuelve si trajo algo.
    fn sondear(&mut self) -> bool {
        let mut e = [0u8; ESTADO];
        if let Err(f) = self.f.a.leer(WHISR, &mut e, true) {
            self.f.anotar(f);
            return false;
        }
        let palabra = |n: usize| bytes::le32(&e, 4 + n * 4).unwrap_or(0);
        let mitades = |v: u32| (v & 0xffff, v >> 16);
        let (p0, p1, p2, p3, p4) = (mitades(palabra(0)), mitades(palabra(1)), mitades(palabra(2)), mitades(palabra(3)), mitades(palabra(4)));
        self.cupo.ordenes = self.cupo.ordenes.saturating_add(p2.0);
        if self.cupo.ordenes_max != 0 {
            self.cupo.ordenes = self.cupo.ordenes.min(self.cupo.ordenes_max);
        }
        self.cupo.paginas = self.cupo.paginas.saturating_add(p0.0 + p0.1 + p1.0 + p1.1);
        self.cupo.descriptores = self.cupo.descriptores.saturating_add(p2.1 + p3.0 + p3.1 + p4.0);

        let mut trajo = false;
        for (cola, cuantos, maximo, largos) in [(0u32, 68usize, 16u16, 72usize), (1, 70, 128, 104)] {
            let n = bytes::le16(&e, cuantos).unwrap_or(0);
            if n == 0 {
                continue;
            }
            if n > maximo {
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
                // Los avisos de envíos liberados no significan nada aquí.
                if connac::clase(p) != Some(paquete::LIBERADOS) {
                    let p = p.to_vec();
                    self.guardar(p);
                    trajo = true;
                }
                o += (largo + 4).next_multiple_of(4);
            }
        }
        trajo
    }

    /// Cabecera de 4 bytes, los datos, el relleno y la cola en cero.
    fn escribir_paquete(&mut self, tipo: u32, partes: &[&[u8]]) -> Result<(), Fallo> {
        let largo: usize = partes.iter().map(|p| p.len()).sum::<usize>() + 4;
        let mut v = Vec::with_capacity(largo + BLOQUE);
        v.extend_from_slice(&(largo as u32 & 0xffff | tipo << 16).to_le_bytes());
        for p in partes {
            v.extend_from_slice(p);
        }
        v.resize(v.len().next_multiple_of(4) + 4, 0);
        // Antes del firmware, siempre bloques enteros.
        if !self.corriendo || v.len() > BLOQUE {
            v.resize(v.len().next_multiple_of(BLOQUE), 0);
        }
        let r = self.f.a.escribir(WTDR1, &v, true);
        if let Err(f) = &r {
            self.f.errores = self.f.errores.saturating_add(1);
            self.f.fallo = Some(alloc::format!("{}", f));
        }
        r
    }

    /// Las páginas de una trama.
    fn paginas(&self, largo: usize) -> u32 {
        match self.cupo.pagina {
            0 => 1,
            p => (largo as u32).saturating_add(self.cupo.deficit).div_ceil(p),
        }
    }
}

impl Bus for TarjetaSd {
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

impl Mensajero for TarjetaSd {
    fn mandar_mcu(&mut self, mensaje: Vec<u8>, descarga: bool) -> Result<(), Fallo> {
        if self.corriendo {
            // Una página por orden; si no queda, se espera a que suelte.
            let hay = espera::hasta(100_000, || {
                if self.cupo.ordenes == 0 {
                    self.sondear();
                }
                self.cupo.ordenes > 0 || self.f.a.ausente()
            });
            if hay {
                self.cupo.ordenes = self.cupo.ordenes.saturating_sub(1);
            }
        }
        self.escribir_paquete(if descarga { TIPO_DESCARGA } else { TIPO_ORDEN }, &[&mensaje])
    }

    fn evento_mcu(&mut self, plazo_us: u64) -> Result<Option<Vec<u8>>, Fallo> {
        let mut hallado = None;
        espera::hasta(plazo_us, || {
            self.sondear();
            if let Some(i) = self.pendientes.iter().position(|p| connac::clase(p) == Some(paquete::EVENTO)) {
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

impl Transporte for TarjetaSd {
    fn es_usb(&self) -> bool {
        // El descriptor de envío es el largo, como por USB.
        true
    }

    fn bus(&self) -> &'static str {
        "SDIO"
    }

    fn chip(&self) -> (u16, u8) {
        self.chip
    }

    fn trozo(&self) -> usize {
        2048
    }

    fn preparar(&mut self) -> Result<(), Fallo> {
        self.pendientes.clear();
        self.esperando = 0;
        self.tomar()?;
        self.reiniciar_radio()?;
        self.corriendo = false;
        self.cupo = Cupo::default();
        self.tomar()?;
        let v = self.leer(regs::CONN_STATUS);
        self.escribir(regs::CONN_STATUS, v & !regs::WIFI_PATCH_DL_STATE);
        self.soltar()?;
        self.tomar()?;
        self.configurar()?;
        esperar(self, "que el chip se encienda", 500_000, regs::CONN_ON_MISC, regs::MISC_FW_PWR_ON, regs::MISC_FW_PWR_ON)?;
        Ok(())
    }

    /// Entre el parche y el firmware el chip quiere soltarse y volver.
    fn tras_parche(&mut self) -> Result<(), Fallo> {
        self.soltar()?;
        self.tomar()
    }

    fn firmware_listo(&mut self) {
        self.corriendo = true;
    }

    fn recursos(&mut self, dato: &[u8]) {
        let campo = |o: usize| bytes::le32(dato, o);
        // Versión, páginas de datos y de órdenes, descriptores, tamaños.
        let (Some(paginas), Some(ordenes), Some(descriptores)) = (campo(4), campo(8), campo(12)) else { return };
        let (Some(pagina), Some(deficit)) = (bytes::le16(dato, 20), bytes::byte(dato, 24)) else { return };
        self.cupo = Cupo {
            paginas,
            descriptores,
            // La propia pregunta todavía ocupa una.
            ordenes: if self.cupo.ordenes != 0 { ordenes } else { ordenes.saturating_sub(1) },
            ordenes_max: ordenes,
            pagina: u32::from(pagina),
            deficit: u32::from(deficit),
        };
    }

    fn transmitir(&mut self, txd: &[u32; 16], trama: &[u8], acceso: Acceso) -> Result<(), ErrorTx> {
        if self.f.a.ausente() {
            return Err(ErrorTx::Ausente);
        }
        if trama.len() > 0x2000 {
            return Err(ErrorTx::Medida);
        }
        let paginas = self.paginas(trama.len());
        if self.cupo.paginas < paginas || self.cupo.descriptores == 0 {
            self.esperando |= 1 << acceso as u8;
            return Err(ErrorTx::ColaLlena);
        }
        let mut d = [0u8; 64];
        for (i, palabra) in txd.iter().enumerate() {
            d[i * 4..i * 4 + 4].copy_from_slice(&palabra.to_le_bytes());
        }
        if self.escribir_paquete(TIPO_DATOS, &[&d, trama]).is_err() {
            return Err(if self.f.a.ausente() { ErrorTx::Ausente } else { ErrorTx::ColaLlena });
        }
        self.cupo.paginas -= paginas;
        self.cupo.descriptores -= 1;
        Ok(())
    }

    fn recoger(&mut self, _numero: u32) -> Llegada {
        let mut llegada = Llegada::default();
        self.f.escribir(WHLPCR, WHLPCR_INT_EN_CLR);
        // Un tope de vueltas: una tarjeta trabada no debe retener el hilo.
        let mut vueltas = 0;
        while self.sondear() && vueltas < 16 {
            vueltas += 1;
        }
        llegada.quedan = vueltas == 16;
        llegada.paquetes.extend(self.pendientes.drain(..));
        if self.esperando != 0 && self.cupo.paginas > 0 && self.cupo.descriptores > 0 {
            llegada.hay_lugar = core::mem::take(&mut self.esperando);
        }
        self.f.escribir(WHLPCR, WHLPCR_INT_EN_SET);
        if let Err(f) = self.f.a.confirmar_interrupcion() {
            self.f.anotar(f);
        }
        llegada
    }

    fn hay_pendientes(&self) -> bool {
        !self.pendientes.is_empty()
    }

    fn detener(&mut self) {
        self.f.escribir(WHLPCR, WHLPCR_INT_EN_CLR);
    }

    fn dormir(&mut self) -> Vec<String> {
        let mut avisos = Vec::new();
        self.f.escribir(WHLPCR, WHLPCR_INT_EN_CLR);
        if let Err(f) = self.f.a.mantener_encendida(true) {
            avisos.push(alloc::format!("la tarjeta perderá la corriente al dormir: {}", f));
        }
        if let Err(f) = self.soltar() {
            avisos.push(alloc::format!("{}", f));
        }
        avisos
    }

    fn despertar(&mut self) -> Result<(), Fallo> {
        if self.f.a.ausente() {
            return Err(Fallo::nuevo(Causa::Ausente, "la tarjeta ya no está"));
        }
        self.tomar()?;
        self.configurar()
    }

    fn presente(&mut self) -> bool {
        !self.f.a.ausente()
    }

    fn resumen(&self) -> String {
        alloc::format!(
            "SDIO; errores {}, páginas libres {}{}",
            self.f.errores,
            self.cupo.paginas,
            self.f.fallo.as_ref().map(|f| alloc::format!("; último fallo: {}", f)).unwrap_or_default()
        )
    }
}
