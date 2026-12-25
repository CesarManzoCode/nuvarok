//! El controlador: identificarlo, quitárselo al firmware, arrancarlo,
//! reiniciarlo, suspenderlo y atender su interrupción.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Aparato;
use biblioteca::tiempo::monotonico;
use controlador::familias::usb::{
    Capacidades, Conexion, EstadoPuerto, Prueba, PuertoRaiz, TipoPunto,
};
use controlador::modulo::Diario;
use controlador::pci::dma::{Coherente, Dma};
use controlador::pci::{Capacidades as Configuracion, Registros, Vectores};
use controlador::{Avisos, Causa, Con, Fallo, espera};
use usb_anfitrion::memoria::{Desc, Pozo};
use usb_anfitrion::periodico::Reparto;
use usb_anfitrion::{Chip, DatosPunto, Envio, Resultado, Senal};

use crate::agenda::{MICROTRAMAS_REPARTO, Nodo, TRAMAS, Traductor};
use crate::colas::{Cola, TrabajoCola};
use crate::iso::{PuntoIso, TrabajoIso};
use crate::regs::{self, cmd, enlace, puerto, qh, sts, token};

/// Vuelta de `FRINDEX` (14 bits).
pub const VUELTA_UF: u32 = 16384;
const AVISO_IRQ: u32 = 0;
const MAX_PUERTOS: usize = 15;
/// Cada cuánto se leen los registros aunque no haya interrupción.
const REVISION_NS: i64 = 10_000_000;

const NVIDIA: u16 = 0x10de;
const VIA: u16 = 0x1106;
const ATI: u16 = 0x1002;
const AMD: u16 = 0x1022;
const INTEL: u16 = 0x8086;
const TDI: u16 = 0x192e;
const NETMOS: u16 = 0x9710;
const GENESYS: u16 = 0x17a0;

pub enum Punto {
    Cola(Cola),
    Iso(PuntoIso),
}

pub enum Trabajo {
    Cola(TrabajoCola),
    Iso(TrabajoIso),
}

pub struct Ehci {
    aparato: Aparato,
    regs: Registros,
    op: usize,
    avisos: Avisos,
    vectores: Option<Vectores>,
    pub diario: Diario,
    dma: Dma,
    version: u16,
    hcs: u32,
    hcc: u32,
    pub puertos: u8,
    /// Hay OHCI o UHCI que se quedan con los aparatos lentos.
    pub companeros: bool,
    /// Traduce él mismo (ChipIdea/TDI): no cede puertos.
    pub tt_integrado: bool,
    /// Los NForce2 viejos no soportan suspender un puerto.
    pub sin_suspension: bool,
    /// Los VIA avisan sobrecorrientes que no hay.
    pub ignorar_sobrecorriente: bool,
    /// MosChip: `FRINDEX` se lee mal al empezar una trama.
    trama_falla: bool,
    pub confirmar_quieto: bool,
    /// Microtramas que el controlador adelanta lo isócrono.
    pub umbral_iso: u32,

    pub qhs: Pozo,
    pub qtds: Pozo,
    pub itds: Pozo,
    pub sitds: Pozo,
    pub lista: Coherente,
    /// El QH que cierra la lista asíncrona.
    pub cabeza: Desc,
    /// El QH sin trabajo en que terminan las listas periódicas (los AMD SB
    /// leen fuera de su memoria con una entrada de la lista vacía).
    pub fondo: Desc,
    pub asincronas: Vec<Desc>,
    pub nodos: Vec<Nodo>,
    /// El primer QH de cada trama.
    pub cabezas: Vec<u32>,
    /// Las isócronas de cada trama: (descriptor, es siTD).
    pub iso_en: Vec<Vec<(Desc, bool)>>,
    pub isos: usize,
    pub reparto: Reparto,
    pub traductores: Vec<Traductor>,

    pub corriendo: bool,
    pub ausente: bool,
    /// Cambios ya contados de cada puerto.
    vistos: [u32; MAX_PUERTOS],
    /// Cambios que el registro no guarda.
    pub cambios_propios: [u32; MAX_PUERTOS],
    /// Puertos que suspendió `suspender`, para reanudarlos.
    dormidos: u32,
    revisar_puertos: bool,
    ultima_revision: i64,
    ultimos_puertos: i64,
}

/// El traspaso del firmware (2.1.7 y 5.1): la capacidad extendida 1 de la
/// configuración PCI.
fn traspaso(caps: &Configuracion<'_>, hcc: u32, diario: &mut Diario) -> Result<(), Fallo> {
    const DEL_BIOS: u32 = 1 << 16;
    const DEL_SISTEMA: u32 = 1 << 24;
    let mut en = (hcc >> 8) & 0xff;
    for _ in 0..48 {
        if en < 0x40 {
            break;
        }
        let c = caps.leer32(en)?;
        if c & 0xff == 1 {
            caps.escribir8(en + 3, 1)?;
            if c & DEL_BIOS == 0 {
                diario.anotar("el firmware no lo tenía");
            } else if espera::hasta(1_000_000, || caps.leer32(en).is_ok_and(|v| v & DEL_BIOS == 0)) {
                diario.anotar("el firmware lo soltó");
            } else {
                diario.avisar("el firmware no lo soltó en 1 s; se le quita");
                caps.escribir32(en, caps.leer32(en)? & !DEL_BIOS | DEL_SISTEMA)?;
            }
            // Sin interrupciones de gestión y con sus estados borrados.
            caps.escribir32(en + 4, 0xe000_0000)?;
            return Ok(());
        }
        en = (c >> 8) & 0xff;
    }
    diario.anotar("sin capacidad de traspaso");
    Ok(())
}

/// Lo que hay que escribir en la configuración PCI de algunos; se repite al
/// reanudar el equipo.
fn ajustes(caps: &Configuracion<'_>, diario: &mut Diario) -> Result<(), Fallo> {
    let (fabricante, chip, revision) = (caps.leer16(0)?, caps.leer16(2)?, caps.leer8(8)?);
    // VT6212: sin esto duerme 1 µs y acapara el bus PCI.
    if fabricante == VIA && chip == 0x3104 && revision & 0xf0 == 0x60 {
        let v = caps.leer8(0x4b)?;
        caps.escribir8(0x4b, v | 0x20)?;
        diario.anotar("VIA VT6212: espera de 10 µs");
    }
    // SB600: los aparatos dejan de responder sin este bit.
    if fabricante == ATI && chip == 0x4386 {
        let v = caps.leer8(0x53)?;
        caps.escribir8(0x53, v | 1 << 3)?;
        diario.anotar("ATI SB600: arreglo de los aparatos que dejan de responder");
    }
    Ok(())
}

impl Ehci {
    pub fn iniciar(aparato: Aparato, avisos: Avisos, mut diario: Diario) -> Result<Ehci, Fallo> {
        let caps = Configuracion::de(&aparato);
        let (fabricante, chip, revision) = (caps.leer16(0)?, caps.leer16(2)?, caps.leer8(8)?);
        if fabricante == AMD && chip == 0x7463 {
            return Err(Fallo::no_soportado(
                "el EHCI del AMD-8111 (no funciona, según las erratas de AMD): sus puertos quedan en sus OHCI",
            ));
        }
        caps.despertar()?;
        let regs = Registros::bar(&aparato, 0, 0x50)?;
        let op = usize::from(regs.leer8(0));
        let version = regs.leer16(regs::HCIVERSION);
        let (hcs, hcc) = (regs.leer32(regs::HCSPARAMS), regs.leer32(regs::HCCPARAMS));
        let mut puertos = (hcs & 0xf) as u8;
        if op < 0x10 || hcs == u32::MAX || puertos == 0 || regs.largo() < op + regs::PORTSC + 4 * usize::from(puertos) {
            return Err(Fallo::protocolo(format!(
                "registros EHCI sin sentido: CAPLENGTH {:#x}, HCSPARAMS {:#010x}, BAR de {:#x} bytes",
                op,
                hcs,
                regs.largo()
            )));
        }
        let companeros = (hcs >> 12) & 0xf;
        let por_companero = (hcs >> 8) & 0xf;
        // El GL880S de Genesys declara más puertos de los que tiene.
        let repartidos = companeros * por_companero;
        if fabricante == GENESYS && repartidos != 0 && u32::from(puertos) > repartidos {
            puertos = repartidos as u8;
        }
        // Ciertos NVIDIA no admiten los QH por encima de 2 GiB.
        let bits = if fabricante == NVIDIA && matches!(chip, 0x003c | 0x005b | 0x00d8 | 0x00e8) { 31 } else { 32 };
        let dma = Dma::nuevo(&aparato, bits)?;
        traspaso(&caps, hcc, &mut diario)?;
        ajustes(&caps, &mut diario)?;
        let mut qhs = Pozo::nuevo(&dma, 128, 32);
        let cabeza = qhs.tomar()?;
        let fondo = qhs.tomar()?;
        let lista = dma.coherente(TRAMAS * 4)?;
        let tt_integrado = fabricante == TDI && chip == 0x0101 || fabricante == INTEL && chip == 0x2e70;
        let mut e = Ehci {
            op,
            avisos,
            vectores: None,
            diario,
            version,
            hcs,
            hcc,
            puertos,
            companeros: companeros != 0,
            tt_integrado,
            sin_suspension: fabricante == NVIDIA && chip == 0x0068 && revision < 0xa4,
            ignorar_sobrecorriente: fabricante == VIA,
            trama_falla: fabricante == NETMOS,
            confirmar_quieto: fabricante == AMD || fabricante == ATI,
            // Con el bit 7 guarda una trama entera; si no, hasta 7 microtramas.
            umbral_iso: if hcc & 0x80 != 0 { 8 } else { (hcc >> 4) & 7 },
            qtds: Pozo::nuevo(&dma, 64, 256),
            itds: Pozo::nuevo(&dma, 128, 64),
            sitds: Pozo::nuevo(&dma, 64, 32),
            qhs,
            lista,
            cabeza,
            fondo,
            asincronas: Vec::new(),
            nodos: Vec::new(),
            cabezas: alloc::vec![enlace::FIN; TRAMAS],
            iso_en: (0..TRAMAS).map(|_| Vec::new()).collect(),
            isos: 0,
            reparto: Reparto::nuevo(MICROTRAMAS_REPARTO),
            traductores: Vec::new(),
            corriendo: false,
            ausente: false,
            vistos: [0; MAX_PUERTOS],
            cambios_propios: [0; MAX_PUERTOS],
            dormidos: 0,
            revisar_puertos: true,
            ultima_revision: 0,
            ultimos_puertos: 0,
            dma,
            regs,
            aparato,
        };
        e.detener_chip();
        e.programar()?;
        e.pedir_interrupcion();
        let linea = format!(
            "EHCI {:x}.{:02x} {:04x}:{:04x}: {} puertos, {} compañeros{}",
            e.version >> 8,
            e.version & 0xff,
            fabricante,
            chip,
            e.puertos,
            companeros,
            if e.tt_integrado { ", traductor propio" } else { "" }
        );
        e.diario.anotar(linea);
        Ok(e)
    }

    pub fn leer_op(&self, r: usize) -> u32 {
        self.regs.leer32(self.op + r)
    }

    pub fn escribir_op(&self, r: usize, v: u32) {
        self.regs.escribir32(self.op + r, v);
    }

    pub fn microtrama(&self) -> u32 {
        let mut v = self.leer_op(regs::FRINDEX);
        if self.trama_falla && v & 7 == 0 {
            v = self.leer_op(regs::FRINDEX);
        }
        v & (VUELTA_UF - 1)
    }

    pub fn con_corriente(&self) -> bool {
        self.hcs & 1 << 4 != 0
    }

    /// Para los dos horarios y el controlador (deja los puertos como están).
    pub fn detener_chip(&mut self) {
        self.corriendo = false;
        if self.ausente {
            return;
        }
        self.escribir_op(regs::USBINTR, 0);
        let orden = self.leer_op(regs::USBCMD);
        self.escribir_op(regs::USBCMD, orden & !(cmd::CORRER | cmd::ASINCRONO | cmd::PERIODICO | cmd::IAAD));
        if !espera::hasta(20_000, || self.leer_op(regs::USBSTS) & sts::DETENIDO != 0) {
            let e = self.leer_op(regs::USBSTS);
            self.diario.avisar(format!("no se detuvo (USBSTS {:#010x})", e));
        }
    }

    /// Reinicia el controlador y lo programa desde cero, sin puntos.
    fn programar(&mut self) -> Result<(), Fallo> {
        self.escribir_op(regs::USBCMD, cmd::REINICIAR);
        espera::exigir("que el EHCI se reinicie", 250_000, || self.leer_op(regs::USBCMD) & cmd::REINICIAR == 0)?;
        if self.tt_integrado {
            let modo = self.leer_op(regs::USBMODE);
            self.escribir_op(regs::USBMODE, modo | 3);
        }
        self.asincronas.clear();
        self.nodos.clear();
        self.iso_en.iter_mut().for_each(Vec::clear);
        self.isos = 0;
        self.reparto = Reparto::nuevo(MICROTRAMAS_REPARTO);
        self.traductores.clear();

        for q in [self.cabeza, self.fondo] {
            self.qhs.limpiar(q);
            self.qhs.poner(q, qh::SIGUIENTE, enlace::FIN);
            self.qhs.poner(q, qh::ALTERNATIVO, enlace::FIN);
            self.qhs.poner(q, qh::TOKEN, token::DETENIDO);
        }
        self.qhs.poner(self.cabeza, qh::HORIZONTAL, self.qhs.bus(self.cabeza) | enlace::QH);
        self.qhs.poner(self.cabeza, qh::CARACTERISTICAS, qh::CABEZA | 2 << 12);
        self.qhs.poner(self.fondo, qh::HORIZONTAL, enlace::FIN);
        self.tejer();

        if self.hcc & 1 != 0 {
            // Todo está por debajo de 4 GiB.
            self.escribir_op(regs::CTRLDSSEGMENT, 0);
        }
        self.escribir_op(regs::PERIODICLISTBASE, self.lista.bus() as u32);
        self.escribir_op(regs::ASYNCLISTADDR, self.qhs.bus(self.cabeza));
        self.escribir_op(regs::USBSTS, sts::A_BORRAR);
        self.aparato.bus_maestro(true).con("encender el bus maestro")?;
        self.arrancar()?;
        // Todos los puertos pasan a este controlador.
        self.escribir_op(regs::CONFIGFLAG, 1);
        espera::pausa_ms(5);
        if self.con_corriente() {
            for n in 1..=self.puertos {
                self.cambiar_puerto(n, 0, puerto::ENERGIA);
            }
            espera::pausa_ms(20);
        }
        self.vistos = [0; MAX_PUERTOS];
        self.cambios_propios = [0; MAX_PUERTOS];
        self.revisar_puertos = true;
        Ok(())
    }

    fn arrancar(&mut self) -> Result<(), Fallo> {
        // Se conserva el modo de estacionamiento que quedó tras el reinicio.
        let orden = self.leer_op(regs::USBCMD) & 0x0f00;
        self.escribir_op(regs::USBCMD, orden | cmd::UMBRAL_1 | cmd::CORRER);
        espera::exigir("que el EHCI arranque", 20_000, || self.leer_op(regs::USBSTS) & sts::DETENIDO == 0)?;
        self.corriendo = true;
        self.escribir_op(regs::USBINTR, sts::INTERRUPCION | sts::ERROR | sts::PUERTO | sts::FALLO_SISTEMA);
        Ok(())
    }

    fn pedir_interrupcion(&mut self) {
        self.vectores = None;
        match Vectores::pedir(&self.aparato, &self.avisos, AVISO_IRQ, 1, 1) {
            Ok(v) => {
                self.diario.anotar(format!("interrupción {}", v.nombre()));
                self.vectores = Some(v);
            }
            Err(f) => self.diario.avisar(format!("sin interrupciones, se sondea: {}", f)),
        }
    }

    fn muerte(&mut self, senales: &mut Vec<Senal>, texto: String) {
        self.diario.avisar(texto.clone());
        self.detener_chip();
        senales.push(Senal::Muerto(texto));
    }
}

impl Drop for Ehci {
    fn drop(&mut self) {
        if !self.ausente {
            self.detener_chip();
            // El reinicio apaga `CONFIGFLAG`: los puertos vuelven a los compañeros.
            self.escribir_op(regs::USBCMD, cmd::REINICIAR);
            espera::hasta(250_000, || self.leer_op(regs::USBCMD) & cmd::REINICIAR == 0);
        }
        let _ = self.aparato.bus_maestro(false);
    }
}

impl Chip for Ehci {
    type Punto = Punto;
    type Trabajo = Trabajo;

    fn capacidades(&self) -> Capacidades {
        Capacidades {
            nombre: format!("EHCI {:x}.{:02x}", self.version >> 8, self.version & 0xff),
            version: self.version,
            asigna_direccion: false,
            max_transferencia: 1 << 20,
            max_paquetes: 1024,
            corrientes: 0,
            fijados: true,
            vuelta_trama: VUELTA_UF,
        }
    }

    fn puertos(&self) -> Vec<PuertoRaiz> {
        (1..=self.puertos)
            .map(|numero| PuertoRaiz { numero, con_energia: self.con_corriente(), ..PuertoRaiz::default() })
            .collect()
    }

    fn dma(&self) -> &Dma {
        &self.dma
    }

    fn diario(&self) -> &Diario {
        &self.diario
    }

    fn describir(&self) -> String {
        let mut s = format!(
            "EHCI {:x}.{:02x}, HCSPARAMS {:#010x}, HCCPARAMS {:#010x}\nUSBCMD {:#010x}, USBSTS {:#010x}, interrupción {}\n",
            self.version >> 8,
            self.version & 0xff,
            self.hcs,
            self.hcc,
            self.leer_op(regs::USBCMD),
            self.leer_op(regs::USBSTS),
            self.vectores.as_ref().map_or("ninguna", Vectores::nombre)
        );
        for n in 1..=self.puertos {
            s.push_str(&format!("puerto {}: PORTSC {:#010x}\n", n, self.portsc(n)));
        }
        s.push_str(&format!("tiempo periódico tomado: {} ‰\n", self.ocupacion()));
        s
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    fn sin_interrupciones(&self) -> bool {
        self.vectores.is_none()
    }

    fn atender(&mut self) {
        if self.ausente {
            return;
        }
        let e = self.leer_op(regs::USBSTS);
        if e != u32::MAX {
            // El fallo del sistema se deja a la vista para que `sondear` lo cuente.
            self.escribir_op(regs::USBSTS, e & sts::A_BORRAR & !sts::FALLO_SISTEMA);
            self.revisar_puertos |= e & sts::PUERTO != 0;
            if e & sts::FALLO_SISTEMA != 0 {
                self.ultima_revision = 0;
            }
        }
        if let Some(v) = &self.vectores {
            let _ = v.confirmar(0);
        }
    }

    fn sondear(&mut self, senales: &mut Vec<Senal>) {
        let ahora = monotonico();
        if self.ausente || (!self.revisar_puertos && ahora.saturating_sub(self.ultima_revision) < REVISION_NS) {
            return;
        }
        self.ultima_revision = ahora;
        let e = self.leer_op(regs::USBSTS);
        if e == u32::MAX {
            self.ausente = true;
            self.muerte(senales, String::from("EHCI: ya no responde (USBSTS en todo unos)"));
            return;
        }
        if e & sts::FALLO_SISTEMA != 0 || (self.corriendo && e & sts::DETENIDO != 0) {
            let orden = self.leer_op(regs::USBCMD);
            self.muerte(senales, format!("EHCI: se detuvo solo (USBSTS {:#010x}, USBCMD {:#010x})", e, orden));
            return;
        }
        if e & sts::PUERTO != 0 {
            self.escribir_op(regs::USBSTS, sts::PUERTO);
            self.revisar_puertos = true;
        }
        // Sin interrupción compartida de por medio, cada tanto se miran igual.
        if self.revisar_puertos || ahora.saturating_sub(self.ultimos_puertos) > 10 * REVISION_NS {
            self.revisar_puertos = false;
            self.ultimos_puertos = ahora;
            for n in 1..=self.puertos {
                let cambios = self.cambios_de(n, self.portsc(n));
                usb_anfitrion::avisar_puerto(&mut self.vistos, n, cambios, senales);
            }
        }
    }

    fn estado_puerto(&mut self, n: u8) -> Result<EstadoPuerto, Fallo> {
        self.estado(n)
    }

    fn borrar_cambios(&mut self, n: u8, cambios: u32) -> Result<(), Fallo> {
        self.borrar(n, cambios)?;
        if let Some(v) = self.vistos.get_mut(usize::from(n) - 1) {
            *v &= !cambios;
        }
        self.revisar_puertos = true;
        Ok(())
    }

    fn conectar_puerto(&mut self, n: u8, asentar: bool) -> Result<Conexion, Fallo> {
        self.conectar(n, asentar)
    }

    fn energia_puerto(&mut self, n: u8, encender: bool) -> Result<(), Fallo> {
        self.energia(n, encender)
    }

    fn deshabilitar_puerto(&mut self, n: u8) -> Result<(), Fallo> {
        self.deshabilitar(n)
    }

    fn suspender_puerto(&mut self, n: u8, despertar: bool) -> Result<(), Fallo> {
        self.dormir_puerto(n, despertar)
    }

    fn reanudar_puerto(&mut self, n: u8) -> Result<(), Fallo> {
        self.despertar_puerto(n)
    }

    fn probar_puerto(&mut self, n: u8, prueba: Prueba) -> Result<(), Fallo> {
        self.probar(n, prueba)
    }

    fn abrir(&mut self, d: &DatosPunto) -> Result<Punto, Fallo> {
        if d.punto.tipo == TipoPunto::Isocrono {
            self.abrir_iso(d).map(Punto::Iso)
        } else {
            self.abrir_cola(d).map(Punto::Cola)
        }
    }

    fn redireccionar(&mut self, p: &mut Punto, d: &DatosPunto) -> Result<(), Fallo> {
        match p {
            Punto::Cola(c) => self.redireccionar_cola(c, d),
            Punto::Iso(i) => {
                i.datos = *d;
                Ok(())
            }
        }
    }

    fn cerrar(&mut self, p: Punto) {
        match p {
            Punto::Cola(c) => self.cerrar_cola(c),
            Punto::Iso(i) => self.cerrar_iso(i),
        }
    }

    fn enviar(&mut self, p: &mut Punto, envio: &Envio<'_>) -> Result<Trabajo, Fallo> {
        match p {
            Punto::Cola(c) => self.enviar_cola(c, envio).map(Trabajo::Cola),
            Punto::Iso(i) => self.enviar_iso(i, envio).map(Trabajo::Iso),
        }
    }

    fn examinar(&mut self, p: &mut Punto, t: &mut Trabajo) -> Option<Resultado> {
        match (p, t) {
            (Punto::Cola(c), Trabajo::Cola(t)) => self.examinar_cola(c, t),
            (Punto::Iso(_), Trabajo::Iso(t)) => self.examinar_iso(t),
            _ => None,
        }
    }

    fn soltar(&mut self, p: &mut Punto, t: Trabajo) {
        match (p, t) {
            (Punto::Cola(_), Trabajo::Cola(t)) => self.soltar_cola(t),
            (Punto::Iso(i), Trabajo::Iso(t)) => self.soltar_iso(i, t),
            _ => {}
        }
    }

    fn parar(&mut self, p: &mut Punto) -> Result<(), Fallo> {
        match p {
            Punto::Cola(c) => self.parar_cola(c),
            Punto::Iso(i) => {
                self.parar_iso(i);
                Ok(())
            }
        }
    }

    fn seguir(&mut self, p: &mut Punto) {
        match p {
            Punto::Cola(c) => self.seguir_cola(c),
            Punto::Iso(i) => self.seguir_iso(i),
        }
    }

    fn vaciar(&mut self, p: &mut Punto) {
        match p {
            Punto::Cola(c) => self.vaciar_cola(c),
            Punto::Iso(i) => self.seguir_iso(i),
        }
    }

    fn secuencia_cero(&mut self, p: &mut Punto) {
        if let Punto::Cola(c) = p {
            self.secuencia_cero_cola(c);
        }
    }

    fn trama(&self) -> Result<u32, Fallo> {
        if self.ausente || !self.corriendo {
            return Err(Fallo::nuevo(Causa::Ausente, "el controlador no está corriendo"));
        }
        Ok(self.microtrama())
    }

    fn ocupacion(&self) -> u32 {
        self.reparto.maximo() / 100
    }

    fn suspender(&mut self) -> Vec<String> {
        if self.ausente {
            return Vec::new();
        }
        self.dormidos = 0;
        for n in 1..=self.puertos {
            let v = self.portsc(n);
            if v & puerto::COMPANERO != 0 {
                continue;
            }
            let dormir = v & puerto::HABILITADO != 0 && v & puerto::SUSPENDIDO == 0 && !self.sin_suspension;
            if dormir {
                self.dormidos |= 1 << n;
            }
            self.cambiar_puerto(n, 0, puerto::DESPERTAR | if dormir { puerto::SUSPENDIDO } else { 0 });
        }
        espera::pausa_ms(10);
        self.detener_chip();
        let _ = self.aparato.bus_maestro(false);
        alloc::vec![format!("EHCI detenido; puertos suspendidos (máscara {:#x})", self.dormidos)]
    }

    fn reanudar(&mut self, notas: &mut Vec<String>) -> Result<bool, Fallo> {
        let caps = Configuracion::de(&self.aparato);
        caps.despertar()?;
        // El firmware puede haberlo tomado otra vez.
        traspaso(&caps, self.hcc, &mut self.diario)?;
        ajustes(&caps, &mut self.diario)?;
        let marca = self.leer_op(regs::CONFIGFLAG);
        if marca == u32::MAX {
            self.ausente = true;
            return Err(Fallo::ausente("EHCI al reanudar"));
        }
        let lista = self.leer_op(regs::PERIODICLISTBASE);
        self.pedir_interrupcion();
        if marca & 1 == 0 || lista != self.lista.bus() as u32 {
            notas.push(format!("el EHCI perdió lo programado (CONFIGFLAG {:#x}, lista {:#x})", marca, lista));
            self.detener_chip();
            return Ok(true);
        }
        self.aparato.bus_maestro(true).con("encender el bus maestro")?;
        self.arrancar()?;
        self.ajustar_horarios();
        for n in 1..=self.puertos {
            if self.dormidos & 1 << n != 0
                && let Err(f) = self.despertar_puerto(n)
            {
                notas.push(f.texto);
            }
        }
        self.dormidos = 0;
        self.revisar_puertos = true;
        notas.push(String::from("el EHCI conservaba lo programado"));
        Ok(false)
    }

    fn apagar(&mut self) {
        self.detener_chip();
    }

    fn reiniciar(&mut self) -> Result<(), Fallo> {
        if self.ausente {
            return Err(Fallo::ausente("EHCI"));
        }
        self.programar()
    }
}
