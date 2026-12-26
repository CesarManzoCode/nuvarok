//! El controlador: identificarlo, quitárselo al firmware, arrancarlo,
//! suspenderlo, reiniciarlo y atender su interrupción.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Aparato;
use biblioteca::tiempo::monotonico;
use controlador::familias::usb::{Capacidades, Conexion, EstadoPuerto, PuertoRaiz, TipoPunto};
use controlador::modulo::Diario;
use controlador::pci::dma::{Coherente, Dma};
use controlador::pci::{Capacidades as Configuracion, Vectores};
use controlador::{Avisos, Causa, Con, Fallo, espera};
use usb_anfitrion::memoria::{Desc, Pozo};
use usb_anfitrion::periodico::Reparto;
use usb_anfitrion::{Chip, DatosPunto, Envio, Resultado, Senal};

use crate::agenda::{Nodo, TRAMAS, TRAMAS_REPARTO, VUELTA_TRAMAS};
use crate::colas::{Cola, TrabajoCola};
use crate::iso::{PuntoIso, TrabajoIso};
use crate::regs::{self, Puertos, cmd, enlace, puerto, sts};

const AVISO_IRQ: u32 = 0;
const MAX_PUERTOS: usize = 8;
const REVISION_NS: i64 = 10_000_000;

const INTEL: u16 = 0x8086;
const VIA: u16 = 0x1106;
const ZHAOXIN: u16 = 0x1d17;
const HP: u16 = 0x103c;

/// `LEGSUP` en la configuración PCI.
const TRASPASO: u32 = 0xc0;
/// Sus bits de estado, que se borran escribiéndolos.
const TRASPASO_ESTADOS: u16 = 0x8f00;
/// Que las interrupciones lleguen por la línea del aparato y no al firmware.
const TRASPASO_INTERRUPCIONES: u16 = 0x2000;
/// En los de Intel, despertar al equipo desde cada puerto.
const DESPERTAR_INTEL: u32 = 0xc4;

pub enum Punto {
    Cola(Cola),
    Iso(PuntoIso),
}

pub enum Trabajo {
    Cola(TrabajoCola),
    Iso(TrabajoIso),
}

pub struct Uhci {
    aparato: Aparato,
    pub io: Puertos,
    avisos: Avisos,
    vectores: Option<Vectores>,
    pub diario: Diario,
    dma: Dma,
    fabricante: u16,
    pub puertos: u8,
    /// VIA y Zhaoxin avisan la sobrecorriente con el bit en 0.
    pub sobrecorriente_invertida: bool,
    /// El de HP tarda más en terminar el reinicio de un puerto.
    pub reinicio_lento: bool,
    pub tds: Pozo,
    pub qhs: Pozo,
    pub lista: Coherente,
    /// La cola fija donde empiezan control y bulk.
    pub cabeza: Desc,
    /// La que cierra la vuelta de recuperación.
    pub recuperar_qh: Desc,
    pub td_fin: Desc,
    /// Control y bulk, en orden: (QH, clase).
    pub colas: Vec<(Desc, u8)>,
    pub nodos: Vec<Nodo>,
    /// El primer QH de cada trama.
    pub cabezas: Vec<u32>,
    pub iso_en: Vec<Vec<Desc>>,
    pub reparto: Reparto,
    /// Transferencias de control y bulk de plena velocidad sin soltar.
    pub pendientes_plena: usize,
    pub corriendo: bool,
    ausente: bool,
    fallo: u16,
    vistos: [u32; MAX_PUERTOS],
    pub cambios_propios: [u32; MAX_PUERTOS],
    dormidos: u32,
    ultima_revision: i64,
}

impl Uhci {
    pub fn iniciar(aparato: Aparato, avisos: Avisos, diario: Diario) -> Result<Uhci, Fallo> {
        let caps = Configuracion::de(&aparato);
        let (fabricante, chip) = (caps.leer16(0)?, caps.leer16(2)?);
        caps.despertar()?;
        let bar = caps.leer32(0x20)?;
        let base = bar & 0xffe0;
        if bar & 1 == 0 || base == 0 {
            return Err(Fallo::protocolo(format!("el BAR 4 de un UHCI son puertos de E/S y dice {:#010x}", bar)));
        }
        // El núcleo habilita los puertos del BAR al pedirlo.
        let (memoria, tamano) = aparato.bar(4).con("AparatoBar(4)")?;
        if memoria.is_some() || tamano < 0x14 {
            return Err(Fallo::protocolo(format!("el BAR 4 mide {:#x} y no son puertos de E/S", tamano)));
        }
        let io = Puertos { base: base as u16 };
        let mut puertos = 0u8;
        while usize::from(puertos) < MAX_PUERTOS && u64::from(regs::PORTSC + 2 * u16::from(puertos)) + 2 <= tamano {
            let v = io.leer16(regs::PORTSC + 2 * u16::from(puertos));
            if v & puerto::SIEMPRE_UNO == 0 || v == u16::MAX {
                break;
            }
            puertos += 1;
        }
        if puertos < 2 {
            puertos = 2;
        }
        let dma = Dma::nuevo(&aparato, 32)?;
        let lista = dma.coherente(TRAMAS * 4)?;
        let mut tds = Pozo::nuevo(&dma, 16, 64);
        let mut qhs = Pozo::nuevo(&dma, 16, 4);
        let (cabeza, recuperar_qh, td_fin) = (qhs.tomar()?, qhs.tomar()?, tds.tomar()?);
        let mut u = Uhci {
            io,
            avisos,
            vectores: None,
            diario,
            fabricante,
            puertos,
            sobrecorriente_invertida: fabricante == VIA || fabricante == ZHAOXIN,
            reinicio_lento: fabricante == HP,
            tds,
            qhs,
            lista,
            cabeza,
            recuperar_qh,
            td_fin,
            colas: Vec::new(),
            nodos: Vec::new(),
            cabezas: alloc::vec![enlace::FIN; TRAMAS],
            iso_en: (0..TRAMAS).map(|_| Vec::new()).collect(),
            reparto: Reparto::nuevo(TRAMAS_REPARTO),
            pendientes_plena: 0,
            corriendo: false,
            ausente: false,
            fallo: 0,
            vistos: [0; MAX_PUERTOS],
            cambios_propios: [0; MAX_PUERTOS],
            dormidos: 0,
            ultima_revision: 0,
            dma,
            aparato,
        };
        u.traspaso()?;
        u.programar()?;
        u.pedir_interrupcion();
        let linea = format!("UHCI {:04x}:{:04x}: {} puertos en {:#x}", fabricante, chip, u.puertos, base);
        u.diario.anotar(linea);
        Ok(u)
    }

    /// Quita las interrupciones de gestión con que el firmware emula el teclado.
    fn traspaso(&mut self) -> Result<(), Fallo> {
        let caps = Configuracion::de(&self.aparato);
        caps.escribir16(TRASPASO, TRASPASO_ESTADOS)?;
        if self.fabricante == INTEL {
            caps.escribir8(DESPERTAR_INTEL, 0)?;
        }
        Ok(())
    }

    fn interrupciones_al_sistema(&self) -> Result<(), Fallo> {
        Configuracion::de(&self.aparato).escribir16(TRASPASO, TRASPASO_INTERRUPCIONES)
    }

    fn detenerse(&mut self) {
        self.corriendo = false;
        if self.ausente {
            return;
        }
        self.io.escribir16(regs::USBINTR, 0);
        let orden = self.io.leer16(regs::USBCMD);
        self.io.escribir16(regs::USBCMD, orden & !cmd::CORRER);
        if !espera::hasta(10_000, || self.io.leer16(regs::USBSTS) & sts::DETENIDO != 0) {
            let e = self.io.leer16(regs::USBSTS);
            self.diario.avisar(format!("no se detuvo (USBSTS {:#06x})", e));
        }
    }

    fn reiniciar_chip(&mut self) -> Result<(), Fallo> {
        self.corriendo = false;
        self.io.escribir16(regs::USBCMD, cmd::REINICIAR);
        if !espera::hasta(100_000, || self.io.leer16(regs::USBCMD) & cmd::REINICIAR == 0) {
            return Err(Fallo::plazo("que el UHCI se reinicie"));
        }
        self.io.escribir16(regs::USBINTR, 0);
        self.io.escribir16(regs::USBCMD, 0);
        Ok(())
    }

    fn arrancar(&mut self) -> Result<(), Fallo> {
        self.io.escribir16(regs::USBSTS, sts::A_BORRAR);
        self.interrupciones_al_sistema()?;
        self.io.escribir16(regs::USBCMD, cmd::CORRER | cmd::CONFIGURADO | cmd::PAQUETE_64);
        if !espera::hasta(10_000, || self.io.leer16(regs::USBSTS) & sts::DETENIDO == 0) {
            return Err(Fallo::plazo("que el UHCI arranque"));
        }
        self.corriendo = true;
        self.io.escribir16(regs::USBINTR, regs::INTERRUPCIONES);
        Ok(())
    }

    /// Reinicia el controlador y lo programa desde cero, sin puntos.
    fn programar(&mut self) -> Result<(), Fallo> {
        self.reiniciar_chip()?;
        self.colas.clear();
        self.nodos.clear();
        self.iso_en.iter_mut().for_each(Vec::clear);
        self.reparto = Reparto::nuevo(TRAMAS_REPARTO);
        self.pendientes_plena = 0;
        self.fallo = 0;
        self.armar_esqueleto();
        self.io.escribir32(regs::FRBASEADD, self.lista.bus() as u32);
        self.io.escribir16(regs::FRNUM, 0);
        self.aparato.bus_maestro(true).con("encender el bus maestro")?;
        self.arrancar()?;
        self.vistos = [0; MAX_PUERTOS];
        self.cambios_propios = [0; MAX_PUERTOS];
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
        self.detenerse();
        senales.push(Senal::Muerto(texto));
    }
}

impl Drop for Uhci {
    fn drop(&mut self) {
        if !self.ausente {
            self.detenerse();
            let _ = self.reiniciar_chip();
        }
        let _ = self.aparato.bus_maestro(false);
    }
}

impl Chip for Uhci {
    type Punto = Punto;
    type Trabajo = Trabajo;

    fn capacidades(&self) -> Capacidades {
        Capacidades {
            nombre: String::from("UHCI 1.1"),
            version: 0x0110,
            asigna_direccion: false,
            max_transferencia: 128 * 1024,
            max_paquetes: 256,
            corrientes: 0,
            fijados: false,
            vuelta_trama: VUELTA_TRAMAS * 8,
        }
    }

    fn puertos(&self) -> Vec<PuertoRaiz> {
        (1..=self.puertos).map(|numero| PuertoRaiz { numero, ..PuertoRaiz::default() }).collect()
    }

    fn dma(&self) -> &Dma {
        &self.dma
    }

    fn diario(&self) -> &Diario {
        &self.diario
    }

    fn describir(&self) -> String {
        let mut s = format!(
            "UHCI, USBCMD {:#06x}, USBSTS {:#06x}, trama {}, interrupción {}\n",
            self.io.leer16(regs::USBCMD),
            self.io.leer16(regs::USBSTS),
            self.numero_trama(),
            self.vectores.as_ref().map_or("ninguna", Vectores::nombre)
        );
        for n in 1..=self.puertos {
            s.push_str(&format!("puerto {}: PORTSC {:#06x}\n", n, self.portsc(n)));
        }
        s.push_str(&format!("tiempo periódico tomado: {} ‰\n", self.ocupacion()));
        s
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    /// No avisa cuando cambia un puerto: hay que mirarlos.
    fn sin_interrupciones(&self) -> bool {
        true
    }

    fn atender(&mut self) {
        if self.ausente {
            return;
        }
        let e = self.io.leer16(regs::USBSTS);
        if e != u16::MAX {
            let graves = e & (sts::FALLO_SISTEMA | sts::FALLO_PROCESO);
            if graves != 0 {
                self.fallo |= graves;
                self.ultima_revision = 0;
            }
            self.io.escribir16(regs::USBSTS, e & sts::A_BORRAR);
        }
        if let Some(v) = &self.vectores {
            let _ = v.confirmar(0);
        }
    }

    fn sondear(&mut self, senales: &mut Vec<Senal>) {
        let ahora = monotonico();
        if self.ausente || ahora.saturating_sub(self.ultima_revision) < REVISION_NS {
            return;
        }
        self.ultima_revision = ahora;
        let e = self.io.leer16(regs::USBSTS);
        if e == u16::MAX {
            self.ausente = true;
            self.muerte(senales, String::from("UHCI: ya no responde (USBSTS en todo unos)"));
            return;
        }
        let graves = self.fallo | e & (sts::FALLO_SISTEMA | sts::FALLO_PROCESO);
        if graves != 0 || self.corriendo && e & sts::DETENIDO != 0 {
            self.fallo = 0;
            self.muerte(senales, format!("UHCI: se detuvo (USBSTS {:#06x}, fallos {:#06x})", e, graves));
            return;
        }
        // Sin línea de interrupción, las causas se borran aquí.
        if self.vectores.is_none() && e & (sts::INTERRUPCION | sts::ERROR | sts::REANUDACION) != 0 {
            self.io.escribir16(regs::USBSTS, e & sts::A_BORRAR);
        }
        for n in 1..=self.puertos {
            let cambios = self.cambios_de(n, self.portsc(n));
            usb_anfitrion::avisar_puerto(&mut self.vistos, n, cambios, senales);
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
        Ok(())
    }

    fn conectar_puerto(&mut self, n: u8, asentar: bool) -> Result<Conexion, Fallo> {
        self.conectar(n, asentar)
    }

    fn deshabilitar_puerto(&mut self, n: u8) -> Result<(), Fallo> {
        self.deshabilitar(n)
    }

    /// Un puerto suspendido avisa solo cuando el aparato pide reanudar.
    fn suspender_puerto(&mut self, n: u8, _despertar: bool) -> Result<(), Fallo> {
        self.dormir_puerto(n)
    }

    fn reanudar_puerto(&mut self, n: u8) -> Result<(), Fallo> {
        self.despertar_puerto(n)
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
            Punto::Iso(i) => i.datos = *d,
        }
        Ok(())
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
            Punto::Iso(i) => self.parar_iso(i),
        }
        Ok(())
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
        Ok(self.numero_trama() * 8)
    }

    fn ocupacion(&self) -> u32 {
        self.reparto.maximo() / 900
    }

    fn suspender(&mut self) -> Vec<String> {
        if self.ausente {
            return Vec::new();
        }
        self.dormidos = 0;
        let mut sobrecargado = false;
        for n in 1..=self.puertos {
            let v = self.portsc(n);
            sobrecargado |= self.estado(n).is_ok_and(|e| e.sobrecorriente);
            if v & puerto::HABILITADO != 0 && v & puerto::SUSPENDIDO == 0 && self.dormir_puerto(n).is_ok() {
                self.dormidos |= 1 << n;
            }
        }
        // Los de Genesys no avisan y algunos de Intel avisan sin parar si hay
        // un puerto en sobrecorriente.
        let avisa = self.fabricante != 0x17a0 && !(self.fabricante == INTEL && sobrecargado);
        self.detenerse();
        self.io.escribir16(regs::USBSTS, sts::A_BORRAR);
        if avisa {
            self.io.escribir16(regs::USBINTR, regs::INTERRUPCION_REANUDAR);
        }
        self.io.escribir16(regs::USBCMD, cmd::SUSPENSION_GLOBAL | cmd::CONFIGURADO);
        espera::pausa_ms(5);
        // Sin interrupciones hacia el sistema mientras duerme.
        let _ = Configuracion::de(&self.aparato).escribir16(TRASPASO, 0);
        if self.fabricante == INTEL && avisa {
            let _ = Configuracion::de(&self.aparato).escribir8(DESPERTAR_INTEL, 3);
        }
        let _ = self.aparato.bus_maestro(false);
        alloc::vec![format!("UHCI suspendido (puertos {:#x})", self.dormidos)]
    }

    fn reanudar(&mut self, notas: &mut Vec<String>) -> Result<bool, Fallo> {
        Configuracion::de(&self.aparato).despertar()?;
        let orden = self.io.leer16(regs::USBCMD);
        if orden == u16::MAX {
            self.ausente = true;
            return Err(Fallo::ausente("UHCI al reanudar"));
        }
        let base = self.io.leer32(regs::FRBASEADD) & !0xfff;
        self.traspaso()?;
        self.pedir_interrupcion();
        if orden & cmd::CONFIGURADO == 0 || base != self.lista.bus() as u32 {
            notas.push(format!("el UHCI perdió lo programado (USBCMD {:#06x}, lista {:#010x})", orden, base));
            self.reiniciar_chip()?;
            return Ok(true);
        }
        self.aparato.bus_maestro(true).con("encender el bus maestro")?;
        self.io.escribir16(regs::USBINTR, 0);
        let global = cmd::SUSPENSION_GLOBAL | cmd::CONFIGURADO;
        self.io.escribir16(regs::USBCMD, global | cmd::REANUDACION_GLOBAL);
        espera::pausa_ms(20);
        self.io.escribir16(regs::USBCMD, cmd::CONFIGURADO);
        espera::pausa_ms(2);
        self.arrancar()?;
        for n in 1..=self.puertos {
            if self.dormidos & 1 << n != 0
                && let Err(f) = self.despertar_puerto(n)
            {
                notas.push(f.texto);
            }
        }
        self.dormidos = 0;
        notas.push(String::from("el UHCI conservaba lo programado"));
        Ok(false)
    }

    fn apagar(&mut self) {
        self.detenerse();
    }

    fn reiniciar(&mut self) -> Result<(), Fallo> {
        if self.ausente {
            return Err(Fallo::ausente("UHCI"));
        }
        self.programar()
    }
}
