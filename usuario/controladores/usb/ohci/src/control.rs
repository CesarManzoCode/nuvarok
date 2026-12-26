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
use controlador::pci::{Capacidades as Configuracion, Registros, Vectores};
use controlador::{Avisos, Causa, Con, Fallo, espera};
use usb_anfitrion::memoria::{Desc, Pozo};
use usb_anfitrion::periodico::Reparto;
use usb_anfitrion::{Chip, DatosPunto, Envio, Resultado, Senal};

use crate::agenda::{Nodo, TRAMAS};
use crate::colas::{Punto, Trabajo};
use crate::regs::{self, control, interrupcion, orden, puerto};

const AVISO_IRQ: u32 = 0;
const MAX_PUERTOS: usize = 15;
const REVISION_NS: i64 = 10_000_000;
/// Duración de la trama en tiempos de bit (12 000 por milisegundo, menos uno).
const INTERVALO: u32 = 0x2edf;

const AMD: u16 = 0x1022;
const ALI: u16 = 0x10b9;
const ITE: u16 = 0x1283;
const COMPAQ: u16 = 0x0e11;

/// Todas las causas, con la habilitación general.
const TODAS: u32 = 0xc000_007f;
const INTERRUPCIONES: u32 = interrupcion::TODAS
    | interrupcion::HECHOS
    | interrupcion::REANUDACION
    | interrupcion::IRRECUPERABLE
    | interrupcion::PUERTOS;

pub struct Ohci {
    aparato: Aparato,
    pub regs: Registros,
    avisos: Avisos,
    vectores: Option<Vectores>,
    pub diario: Diario,
    dma: Dma,
    revision: u8,
    pub puertos: u8,
    raiz_a: u32,
    raiz_b: u32,
    /// Lo que tarda la corriente de un puerto en estar buena.
    pub asentamiento_ms: u64,
    /// Suspender no funciona en este.
    pub sin_suspension: bool,
    /// AMD-756: lecturas corrompidas del concentrador raíz.
    amd756: bool,
    /// Compaq ZFMicro: pide una pausa antes de tocar las listas.
    zfmicro: bool,
    /// SiS, OPTi y otros pierden `HcControl` al reiniciarse.
    reinicio_doble: bool,
    /// El firmware dejó dicho que hay algo que puede despertar el equipo.
    despertar_conectado: u32,
    pub eds: Pozo,
    pub tds: Pozo,
    pub itds: Pozo,
    pub hcca: Coherente,
    pub controles: Vec<Desc>,
    pub bulks: Vec<Desc>,
    pub nodos: Vec<Nodo>,
    pub reparto: Reparto,
    /// Lo último escrito en `HcControl`.
    control: u32,
    ausente: bool,
    irrecuperable: bool,
    vistos: [u32; MAX_PUERTOS],
    dormidos: u32,
    revisar_puertos: bool,
    ultima_revision: i64,
    ultimos_puertos: i64,
}

impl Ohci {
    pub fn iniciar(aparato: Aparato, avisos: Avisos, diario: Diario) -> Result<Ohci, Fallo> {
        let caps = Configuracion::de(&aparato);
        let (fabricante, chip) = (caps.leer16(0)?, caps.leer16(2)?);
        let (subfabricante, subaparato) = (caps.leer16(0x2c)?, caps.leer16(0x2e)?);
        caps.despertar()?;
        let regs = Registros::bar(&aparato, 0, regs::PUERTO + 4)?;
        let revision = regs.leer32(regs::REVISION);
        if revision == u32::MAX || revision & 0xf0 != 0x10 {
            return Err(Fallo::protocolo(format!("HcRevision {:#010x}: no es un OHCI 1.x", revision)));
        }
        let dma = Dma::nuevo(&aparato, 32)?;
        let hcca = dma.coherente(256)?;
        let amd756 = fabricante == AMD && chip == 0x740c;
        let sin_suspension = amd756
            || (fabricante == ALI && chip == 0x5237 && subfabricante == 0x1179 && subaparato == 0x0004)
            || (fabricante == ITE && chip == 0x8152);
        let mut o = Ohci {
            avisos,
            vectores: None,
            diario,
            revision: revision as u8,
            puertos: 0,
            raiz_a: 0,
            raiz_b: 0,
            asentamiento_ms: 20,
            sin_suspension,
            amd756,
            zfmicro: fabricante == COMPAQ && chip == 0xa0f8,
            reinicio_doble: false,
            despertar_conectado: 0,
            eds: Pozo::nuevo(&dma, 16, 8),
            tds: Pozo::nuevo(&dma, 16, 32),
            itds: Pozo::nuevo(&dma, 32, 16),
            hcca,
            controles: Vec::new(),
            bulks: Vec::new(),
            nodos: Vec::new(),
            reparto: Reparto::nuevo(TRAMAS),
            control: 0,
            ausente: false,
            irrecuperable: false,
            vistos: [0; MAX_PUERTOS],
            dormidos: 0,
            revisar_puertos: true,
            ultima_revision: 0,
            ultimos_puertos: 0,
            dma,
            regs,
            aparato,
        };
        o.raiz_a = o.leer_raiz(regs::RAIZ_A, 0xfc0f_e000);
        let puertos = o.raiz_a & 0xff;
        if puertos == 0 || puertos > MAX_PUERTOS as u32 || o.regs.largo() < regs::PUERTO + 4 * puertos as usize {
            return Err(Fallo::protocolo(format!("HcRhDescriptorA {:#010x} dice {} puertos", o.raiz_a, puertos)));
        }
        o.puertos = puertos as u8;
        o.traspaso()?;
        o.programar()?;
        o.pedir_interrupcion();
        let linea = format!(
            "OHCI {}.{} {:04x}:{:04x}: {} puertos",
            o.revision >> 4,
            o.revision & 0xf,
            fabricante,
            chip,
            o.puertos
        );
        o.diario.anotar(linea);
        Ok(o)
    }

    pub fn leer_raiz(&self, registro: usize, reservados: u32) -> u32 {
        let mut v = self.regs.leer32(registro);
        if self.amd756 {
            for _ in 0..100 {
                if v & reservados == 0 {
                    break;
                }
                v = self.regs.leer32(registro);
            }
        }
        v
    }

    /// El traspaso del firmware (5.1.1.3).
    fn traspaso(&mut self) -> Result<(), Fallo> {
        let c = self.regs.leer32(regs::CONTROL);
        if c == u32::MAX {
            return Err(Fallo::ausente("OHCI"));
        }
        self.despertar_conectado |= c & control::DESPERTAR_CONECTADO;
        if c & control::DEL_FIRMWARE == 0 {
            self.diario.anotar("el firmware no lo tenía");
            return Ok(());
        }
        self.regs.escribir32(regs::HABILITAR, interrupcion::CAMBIO_DE_DUENO);
        self.regs.escribir32(regs::ORDEN, orden::PEDIR_CONTROL);
        if espera::hasta(1_000_000, || self.regs.leer32(regs::CONTROL) & control::DEL_FIRMWARE == 0) {
            self.diario.anotar("el firmware lo soltó");
        } else {
            self.diario.avisar("el firmware no lo soltó en 1 s; se reinicia igual");
        }
        Ok(())
    }

    pub fn operativo(&self) -> bool {
        !self.ausente && self.control & control::ESTADO == control::OPERATIVO
    }

    pub fn numero_trama(&self) -> u32 {
        self.regs.leer32(regs::NUMERO_TRAMA) & 0xffff
    }

    pub fn pausa_de_chip(&self) {
        if self.zfmicro {
            espera::pausa_ms(1);
        }
    }

    pub fn cambiar_control(&mut self, quitar: u32, poner: u32) {
        self.control = self.control & !quitar | poner;
        self.pausa_de_chip();
        self.regs.escribir32(regs::CONTROL, self.control);
    }

    pub fn siempre_con_corriente(&self) -> bool {
        self.raiz_a & 1 << 9 != 0
    }

    pub fn corta_corriente(&self, n: u8) -> bool {
        !self.siempre_con_corriente() && self.raiz_a & 1 << 8 != 0 && self.raiz_b & 1 << (16 + u32::from(n)) != 0
    }

    fn control_normal(&self) -> u32 {
        control::PROPORCION
            | control::PERIODICA
            | control::ISOCRONAS
            | control::CONTROL
            | control::BULK
            | control::OPERATIVO
            | self.despertar_conectado
    }

    fn reiniciar_chip(&mut self) -> Result<(), Fallo> {
        self.regs.escribir32(regs::ORDEN, orden::REINICIAR);
        // Tarda 10 µs como mucho.
        if !espera::hasta(1_000, || self.regs.leer32(regs::ORDEN) & orden::REINICIAR == 0) {
            return Err(Fallo::plazo("que el OHCI se reinicie"));
        }
        Ok(())
    }

    /// Reinicia el controlador y el bus y lo programa desde cero, sin puntos.
    fn programar(&mut self) -> Result<(), Fallo> {
        self.regs.escribir32(regs::DESHABILITAR, TODAS);
        self.controles.clear();
        self.bulks.clear();
        self.nodos.clear();
        self.reparto = Reparto::nuevo(TRAMAS);
        self.hcca.poner_cero(0, 256);
        self.irrecuperable = false;
        self.aparato.bus_maestro(true).con("encender el bus maestro")?;

        // 50 ms de reinicio en el bus, para que todos los aparatos lo vean.
        self.control = control::REINICIO | self.despertar_conectado;
        self.regs.escribir32(regs::CONTROL, self.control);
        espera::pausa_ms(50);
        for intento in 0..2 {
            self.reiniciar_chip()?;
            // De aquí a operativo no pueden pasar 2 ms.
            if self.reinicio_doble {
                self.regs.escribir32(regs::CONTROL, self.control);
            }
            self.regs.escribir32(regs::ESTADO, TODAS);
            self.regs.escribir32(regs::CABEZA_CONTROL, 0);
            self.regs.escribir32(regs::CABEZA_BULK, 0);
            self.regs.escribir32(regs::HCCA, self.hcca.bus() as u32);
            let mayor_paquete = (6 * (INTERVALO - 210) / 7) & 0x7fff;
            let alterno = !self.regs.leer32(regs::INTERVALO_TRAMA) & 1 << 31;
            self.regs.escribir32(regs::INTERVALO_TRAMA, alterno | mayor_paquete << 16 | INTERVALO);
            self.regs.escribir32(regs::INICIO_PERIODICO, INTERVALO * 9 / 10);
            self.regs.escribir32(regs::UMBRAL_LENTO, 0x628);
            self.control = self.control_normal();
            self.regs.escribir32(regs::CONTROL, self.control);
            if self.regs.leer32(regs::INTERVALO_TRAMA) & 0x3fff_0000 != 0 && self.regs.leer32(regs::INICIO_PERIODICO) != 0 {
                break;
            }
            if intento == 1 {
                return Err(Fallo::protocolo(format!(
                    "el OHCI no guarda la duración de trama (HcFmInterval {:#010x})",
                    self.regs.leer32(regs::INTERVALO_TRAMA)
                )));
            }
            self.reinicio_doble = true;
            self.control = control::REINICIO | self.despertar_conectado;
        }

        if self.amd756 {
            // Corriente siempre puesta y sin protección por puerto.
            self.raiz_a = (self.raiz_a | 1 << 9) & !(1 << 8 | 1 << 11);
            self.regs.escribir32(regs::RAIZ_A, self.raiz_a);
        }
        self.raiz_b = self.regs.leer32(regs::RAIZ_B);
        if !self.siempre_con_corriente() {
            self.regs.escribir32(regs::RAIZ_ESTADO, 1 << 16);
            for n in 0..usize::from(self.puertos) {
                self.regs.escribir32(regs::PUERTO + 4 * n, puerto::ORDEN_ENCENDER);
            }
        }
        // POTPGT, en unidades de 2 ms.
        self.asentamiento_ms = u64::from(self.raiz_a >> 24).saturating_mul(2).max(20);
        espera::pausa_ms(self.asentamiento_ms);
        self.regs.escribir32(regs::HABILITAR, INTERRUPCIONES);
        self.vistos = [0; MAX_PUERTOS];
        self.revisar_puertos = true;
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

    /// En estado de reinicio no toca la memoria.
    fn detener_chip(&mut self) {
        self.control = control::REINICIO | self.despertar_conectado;
        if self.ausente {
            return;
        }
        self.regs.escribir32(regs::DESHABILITAR, TODAS);
        self.regs.escribir32(regs::CONTROL, self.control);
    }

    fn muerte(&mut self, senales: &mut Vec<Senal>, texto: String) {
        self.diario.avisar(texto.clone());
        self.detener_chip();
        senales.push(Senal::Muerto(texto));
    }
}

impl Drop for Ohci {
    fn drop(&mut self) {
        self.detener_chip();
        let _ = self.aparato.bus_maestro(false);
    }
}

impl Chip for Ohci {
    type Punto = Punto;
    type Trabajo = Trabajo;

    fn capacidades(&self) -> Capacidades {
        let version = u16::from(self.revision >> 4) << 8 | u16::from(self.revision & 0xf) << 4;
        Capacidades {
            nombre: format!("OHCI {}.{}", self.revision >> 4, self.revision & 0xf),
            version,
            asigna_direccion: false,
            max_transferencia: 256 * 1024,
            max_paquetes: 256,
            corrientes: 0,
            fijados: false,
            vuelta_trama: 1 << 19,
        }
    }

    fn puertos(&self) -> Vec<PuertoRaiz> {
        (1..=self.puertos)
            .map(|numero| PuertoRaiz { numero, con_energia: self.corta_corriente(numero), ..PuertoRaiz::default() })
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
            "OHCI {}.{}, HcControl {:#010x}, HcInterruptStatus {:#010x}, trama {}, interrupción {}\n",
            self.revision >> 4,
            self.revision & 0xf,
            self.regs.leer32(regs::CONTROL),
            self.regs.leer32(regs::ESTADO),
            self.numero_trama(),
            self.vectores.as_ref().map_or("ninguna", Vectores::nombre)
        );
        for n in 1..=self.puertos {
            s.push_str(&format!("puerto {}: estado {:#010x}\n", n, self.leer_puerto(n)));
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
        let s = self.regs.leer32(regs::ESTADO);
        if s != u32::MAX {
            if s & interrupcion::IRRECUPERABLE != 0 {
                self.irrecuperable = true;
                self.ultima_revision = 0;
                self.regs.escribir32(regs::DESHABILITAR, interrupcion::TODAS);
            }
            if s & interrupcion::PUERTOS != 0 {
                // Queda activa mientras haya cambios: se vuelve a habilitar al
                // borrarlos.
                self.regs.escribir32(regs::DESHABILITAR, interrupcion::PUERTOS);
                self.revisar_puertos = true;
            }
            self.regs.escribir32(regs::ESTADO, s & !interrupcion::IRRECUPERABLE);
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
        let c = self.regs.leer32(regs::CONTROL);
        if c == u32::MAX {
            self.ausente = true;
            self.muerte(senales, String::from("OHCI: ya no responde (HcControl en todo unos)"));
            return;
        }
        let s = self.regs.leer32(regs::ESTADO);
        if self.irrecuperable || s & interrupcion::IRRECUPERABLE != 0 {
            self.irrecuperable = false;
            self.muerte(senales, format!("OHCI: error irrecuperable (HcControl {:#010x}, estado {:#010x})", c, s));
            return;
        }
        if self.operativo() && c & control::ESTADO == control::REINICIO {
            self.muerte(senales, format!("OHCI: se reinició solo (HcControl {:#010x})", c));
            return;
        }
        if s & interrupcion::HECHOS != 0 && self.vectores.is_none() {
            self.regs.escribir32(regs::ESTADO, interrupcion::HECHOS);
        }
        if self.revisar_puertos || ahora.saturating_sub(self.ultimos_puertos) > 10 * REVISION_NS {
            self.revisar_puertos = false;
            self.ultimos_puertos = ahora;
            for n in 1..=self.puertos {
                let cambios = Ohci::cambios_de(self.leer_puerto(n));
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
        self.regs.escribir32(regs::ESTADO, interrupcion::PUERTOS);
        self.regs.escribir32(regs::HABILITAR, interrupcion::PUERTOS);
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

    /// Un puerto suspendido se despierta solo si el aparato lo pide.
    fn suspender_puerto(&mut self, n: u8, _despertar: bool) -> Result<(), Fallo> {
        self.dormir_puerto(n)
    }

    fn reanudar_puerto(&mut self, n: u8) -> Result<(), Fallo> {
        self.despertar_puerto(n)
    }

    fn abrir(&mut self, d: &DatosPunto) -> Result<Punto, Fallo> {
        self.abrir_punto(d)
    }

    fn redireccionar(&mut self, p: &mut Punto, d: &DatosPunto) -> Result<(), Fallo> {
        self.redireccionar_punto(p, d);
        Ok(())
    }

    fn cerrar(&mut self, p: Punto) {
        self.cerrar_punto(p);
    }

    fn enviar(&mut self, p: &mut Punto, envio: &Envio<'_>) -> Result<Trabajo, Fallo> {
        if p.datos.punto.tipo == TipoPunto::Isocrono {
            self.enviar_iso(p, envio).map(Trabajo::Iso)
        } else {
            self.enviar_cola(p, envio).map(Trabajo::Cola)
        }
    }

    fn examinar(&mut self, p: &mut Punto, t: &mut Trabajo) -> Option<Resultado> {
        match t {
            Trabajo::Cola(t) => self.examinar_cola(p, t),
            Trabajo::Iso(t) => self.examinar_iso(p, t),
        }
    }

    fn soltar(&mut self, _p: &mut Punto, t: Trabajo) {
        match t {
            Trabajo::Cola(t) => self.soltar_cola(t),
            Trabajo::Iso(t) => self.soltar_iso(t),
        }
    }

    fn parar(&mut self, p: &mut Punto) -> Result<(), Fallo> {
        self.parar_punto(p);
        Ok(())
    }

    fn seguir(&mut self, p: &mut Punto) {
        self.seguir_punto(p);
    }

    fn vaciar(&mut self, p: &mut Punto) {
        self.vaciar_punto(p);
    }

    fn secuencia_cero(&mut self, p: &mut Punto) {
        self.secuencia_cero_punto(p);
    }

    fn trama(&self) -> Result<u32, Fallo> {
        if !self.operativo() {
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
        if self.sin_suspension {
            self.detener_chip();
            let _ = self.aparato.bus_maestro(false);
            return alloc::vec![String::from("OHCI apagado: no sabe suspenderse")];
        }
        self.dormidos = 0;
        for n in 1..=self.puertos {
            let v = self.leer_puerto(n);
            if v & puerto::HABILITADO != 0 && v & puerto::SUSPENDIDO == 0 && self.dormir_puerto(n).is_ok() {
                self.dormidos |= 1 << n;
            }
        }
        self.regs.escribir32(regs::DESHABILITAR, TODAS);
        // Que conectar o desconectar algo cuente como pedido de despertar.
        self.regs.escribir32(regs::RAIZ_ESTADO, 1 << 15);
        let despertar = if self.despertar_conectado != 0 { control::DESPERTAR } else { 0 };
        self.cambiar_control(control::ESTADO, control::SUSPENDIDO | despertar);
        espera::pausa_ms(5);
        let _ = self.aparato.bus_maestro(false);
        alloc::vec![format!("OHCI suspendido (puertos {:#x})", self.dormidos)]
    }

    fn reanudar(&mut self, notas: &mut Vec<String>) -> Result<bool, Fallo> {
        Configuracion::de(&self.aparato).despertar()?;
        let c = self.regs.leer32(regs::CONTROL);
        if c == u32::MAX {
            self.ausente = true;
            return Err(Fallo::ausente("OHCI al reanudar"));
        }
        self.pedir_interrupcion();
        let estado = c & control::ESTADO;
        let hcca = self.regs.leer32(regs::HCCA);
        if c & control::DEL_FIRMWARE != 0
            || hcca != self.hcca.bus() as u32
            || (estado != control::SUSPENDIDO && estado != control::REANUDAR)
        {
            notas.push(format!("el OHCI perdió lo programado (HcControl {:#010x}, HCCA {:#010x})", c, hcca));
            self.traspaso()?;
            self.detener_chip();
            return Ok(true);
        }
        self.aparato.bus_maestro(true).con("encender el bus maestro")?;
        self.control = self.control_normal() & !control::ESTADO | control::REANUDAR;
        self.regs.escribir32(regs::CONTROL, self.control);
        espera::pausa_ms(20);
        self.control = self.control_normal();
        self.regs.escribir32(regs::CONTROL, self.control);
        self.regs.escribir32(regs::HABILITAR, INTERRUPCIONES);
        for n in 1..=self.puertos {
            if self.dormidos & 1 << n != 0
                && let Err(f) = self.despertar_puerto(n)
            {
                notas.push(f.texto);
            }
        }
        self.dormidos = 0;
        self.revisar_puertos = true;
        notas.push(String::from("el OHCI conservaba lo programado"));
        Ok(false)
    }

    fn apagar(&mut self) {
        self.detener_chip();
    }

    fn reiniciar(&mut self) -> Result<(), Fallo> {
        if self.ausente {
            return Err(Fallo::ausente("OHCI"));
        }
        self.programar()
    }
}
