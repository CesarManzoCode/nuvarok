//! Los Bluetooth de Intel por PCIe (desde BlazarI). El paquete HCI viaja en
//! memoria DMA con cuatro bytes de clase delante; hay una cola de ida y una de
//! vuelta, sus índices en memoria y un timbre en los registros. El chip avisa
//! por GP0 cada vez que cambia de etapa (ROM, cargador, operativa, D3).

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::Aparato;
use biblioteca::interfaz::{ModoInterrupcion, Paquete};
use biblioteca::tiempo::monotonico;
use bluetooth_transporte::Enlace;
use controlador::familias::bluetooth::{Capacidades, ErrorEnvio, Novedades, PaqueteHci, TipoHci, Transporte};
use controlador::pci::{Coherente, Dma, Registros, Vectores, dma};
use controlador::{Avisos, Con, Fallo, espera};

/// Registros.
const CONTROL: usize = 0x024;
const ETAPA: usize = 0x108;
const DORMIR: usize = 0x114;
const CONTEXTO_BAJO: usize = 0x118;
const CONTEXTO_ALTO: usize = 0x11c;
const TIMBRE: usize = 0x460;
const CAUSAS_DATOS: usize = 0x2800;
const MASCARA_DATOS: usize = 0x2804;
const CAUSAS_CHIP: usize = 0x2808;
const MASCARA_CHIP: usize = 0x280c;
const REARMAR: usize = 0x2810;
const VECTOR_DE: usize = 0x2880;
const TAMANIO_REGISTROS: usize = 0x2900;

/// CONTROL.
const ENCENDIDA: u32 = 1 << 0;
const INICIAR_MAC: u32 = 1 << 6;
const INICIAR_FUNCION: u32 = 1 << 7;
const MAESTRO_QUIETO: u32 = 1 << 28;
const DESCONECTAR_MAESTRO: u32 = 1 << 29;
const REINICIO: u32 = 1 << 31;

/// ETAPA.
const EN_ROM: u32 = 1 << 0;
const EN_INTERMEDIA: u32 = 1 << 1;
const EN_OPERATIVA: u32 = 1 << 2;
const BLOQUEADA: u32 = (1 << 10) | (1 << 11);
const ABORTADA: u32 = 1 << 13;
const D3_LISTO: u32 = 1 << 24;

/// Causas del chip.
const GP0: u32 = 1 << 0;
const EXCEPCION: u32 = 1 << 3;
const VOLCADO: u32 = 1 << 5;
/// Cada causa atendida y su número para la tabla de vectores.
const VECTORES_DE_CAUSA: [usize; 8] = [0x00, 0x01, 0x20, 0x21, 0x22, 0x23, 0x25, 0x27];
const CAUSAS_DE_DATOS: u32 = 0b11;
const CAUSAS_DEL_CHIP: u32 = 0b1010_1111;
const SIN_BORRADO_SOLO: u8 = 1 << 7;

const COLAS_IDA: u16 = 32;
const COLAS_VUELTA: u16 = 64;
const BUFER: usize = 4096;
/// Los índices: dónde está cada fila, con la cola de ida (0) y la de vuelta (1).
const TR_HIA: usize = 0;
const TR_TIA: usize = 128;
const CR_HIA: usize = 256;
const CR_TIA: usize = 384;
const TIMBRE_VUELTA: u32 = 513;
const CONTEXTO: usize = 152;
const PAGINAS: usize = 256;
const PAGINA: usize = 4096;
/// La salida de depuración que no necesita memoria del equipo.
const SIN_DEPURACION: u32 = 6 << 4;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Vida {
    Rom,
    Cargando,
    ReinicioIntel,
    /// Arrancó la operativa: falta que confirme D0.
    EsperandoD0,
    ReinicioHci,
    D0,
    D3,
}

/// La memoria que el chip pagina en el equipo.
struct Paginacion {
    extension: Coherente,
    _tabla: Coherente,
    _paginas: Coherente,
}

impl Paginacion {
    fn nueva(dominio: &Dma) -> Result<Paginacion, Fallo> {
        let extension = dominio.coherente(20)?;
        let tabla = dominio.coherente(8 + PAGINAS * 8)?;
        let paginas = dominio.coherente(PAGINAS * PAGINA)?;
        tabla.escribir(0, PAGINAS as u32);
        tabla.escribir(4, PAGINA as u32);
        for i in 0..PAGINAS {
            let d = paginas.bus_en(i * PAGINA);
            tabla.escribir(8 + i * 8, (d >> 32) as u32);
            tabla.escribir(12 + i * 8, d as u32);
        }
        // Versión y largo, y un campo de paginación con la tabla.
        extension.escribir(0, 0xa00au16);
        extension.escribir(2, 4u16);
        extension.escribir(4, 0x0081u16);
        extension.escribir(6, 3u16);
        extension.escribir(8, (tabla.bus() >> 32) as u32);
        extension.escribir(12, tabla.bus() as u32);
        extension.escribir(16, (8 + PAGINAS * 8) as u32);
        Ok(Paginacion { extension, _tabla: tabla, _paginas: paginas })
    }
}

pub struct Pcie {
    aparato: Aparato,
    registros: Registros,
    vectores: Vectores,
    avisos: Avisos,
    modelo: u16,
    contexto: Coherente,
    indices: Coherente,
    tfds: Coherente,
    frbds: Coherente,
    hechos_vuelta: Coherente,
    ida: Coherente,
    vuelta: Coherente,
    _hechos_ida: Coherente,
    _paginacion: Option<Paginacion>,
    vida: Vida,
    /// Avisos GP0 y envíos terminados desde que se encendió.
    gp0: u32,
    enviados: u32,
    llegados: VecDeque<PaqueteHci>,
    averia: Option<String>,
    suspendido: bool,
    ausente: bool,
}

impl Pcie {
    pub fn abrir(aparato: Aparato, avisos: Avisos, modelo: u16) -> Result<Pcie, Fallo> {
        let registros = Registros::bar(&aparato, 0, TAMANIO_REGISTROS)?;
        let vectores = Vectores::pedir_de(&aparato, &avisos, 1, 1, 1, &[ModoInterrupcion::MsiX])?;
        let dominio = Dma::nuevo(&aparato, 64)?;
        let contexto = dominio.coherente(CONTEXTO)?;
        let indices = dominio.coherente(512)?;
        let tfds = dominio.coherente(usize::from(COLAS_IDA) * 16)?;
        let hechos_ida = dominio.coherente(usize::from(COLAS_IDA) * 4)?;
        let frbds = dominio.coherente(usize::from(COLAS_VUELTA) * 16)?;
        let hechos_vuelta = dominio.coherente(usize::from(COLAS_VUELTA) * 4)?;
        let ida = dominio.coherente(usize::from(COLAS_IDA) * BUFER)?;
        let vuelta = dominio.coherente(usize::from(COLAS_VUELTA) * BUFER)?;
        // Los BlazarI no paginan.
        let paginacion = if matches!(modelo, 0x4d76 | 0xa876) { None } else { Some(Paginacion::nueva(&dominio)?) };

        contexto.escribir(0, 1u16);
        contexto.escribir(2, CONTEXTO as u16);
        for (en, direccion) in [(16, TR_HIA), (24, TR_TIA), (32, CR_HIA), (40, CR_TIA)] {
            contexto.escribir(en, indices.bus_en(direccion));
        }
        contexto.escribir(48, 2u16);
        contexto.escribir(50, 2u16);
        // Buffers de 4 KiB.
        contexto.escribir(52, 0x04u32);
        contexto.escribir(56, tfds.bus());
        contexto.escribir(64, hechos_ida.bus());
        contexto.escribir(72, COLAS_IDA);
        contexto.escribir(74, COLAS_IDA);
        contexto.escribir(80, frbds.bus());
        contexto.escribir(88, hechos_vuelta.bus());
        contexto.escribir(96, COLAS_VUELTA);
        contexto.escribir(98, 1u16);
        contexto.escribir(100, COLAS_VUELTA);
        contexto.escribir(102, 1u16);
        contexto.escribir(124, SIN_DEPURACION);
        if let Some(p) = &paginacion {
            contexto.escribir(128, p.extension.bus());
            contexto.escribir(136, 20u32 | (1 << 30) | (1 << 31));
        }

        aparato.bus_maestro(true).con("encender el bus maestro")?;
        let mut pcie = Pcie {
            aparato,
            registros,
            vectores,
            avisos,
            modelo,
            contexto,
            indices,
            tfds,
            frbds,
            hechos_vuelta,
            ida,
            vuelta,
            _hechos_ida: hechos_ida,
            _paginacion: paginacion,
            vida: Vida::Rom,
            gp0: 0,
            enviados: 0,
            llegados: VecDeque::new(),
            averia: None,
            suspendido: false,
            ausente: false,
        };
        pcie.encender()?;
        Ok(pcie)
    }

    fn leer(&self, registro: usize) -> u32 {
        self.registros.leer32(registro)
    }

    fn escribir(&self, registro: usize, v: u32) {
        self.registros.escribir32(registro, v);
    }

    /// Reinicio de la función: la etapa tiene que quedar en cero.
    fn parar(&self) -> Result<(), Fallo> {
        let apagar = ENCENDIDA | INICIAR_MAC | INICIAR_FUNCION;
        self.escribir(CONTROL, (self.leer(CONTROL) & !apagar) | DESCONECTAR_MAESTRO);
        let _ = espera::hasta(30_000, || self.leer(CONTROL) & MAESTRO_QUIETO != 0);
        espera::pausa_ms(10);
        self.escribir(CONTROL, (self.leer(CONTROL) & !apagar) | REINICIO);
        espera::pausa_ms(10);
        match self.leer(ETAPA) {
            0 => Ok(()),
            v => Err(Fallo::protocolo(format!("tras el reinicio la etapa de arranque vale {v:#010x}"))),
        }
    }

    fn encender(&mut self) -> Result<(), Fallo> {
        self.parar()?;
        for causa in VECTORES_DE_CAUSA {
            self.registros.escribir8(VECTOR_DE + causa, SIN_BORRADO_SOLO);
        }
        self.escribir(MASCARA_DATOS, !CAUSAS_DE_DATOS);
        self.escribir(MASCARA_CHIP, !CAUSAS_DEL_CHIP);
        self.poner_indices_en_cero();
        self.llegados.clear();
        self.escribir(CONTEXTO_BAJO, self.contexto.bus() as u32);
        self.escribir(CONTEXTO_ALTO, (self.contexto.bus() >> 32) as u32);
        // BlazarIW tarda en terminar su reinicio.
        if self.modelo == 0x4d76 {
            espera::pausa_ms(50);
        }
        self.vida = Vida::Rom;
        let antes = self.gp0;
        let v = self.leer(CONTROL) & !(INICIAR_FUNCION | DESCONECTAR_MAESTRO | REINICIO);
        self.escribir(CONTROL, v | ENCENDIDA | INICIAR_MAC);
        self.escribir(CONTROL, self.leer(CONTROL) | INICIAR_FUNCION);
        self.esperar_gp0(antes, 3000, "que arranque la ROM")?;
        let etapa = self.leer(ETAPA);
        if etapa & EN_ROM == 0 {
            return Err(Fallo::protocolo(format!("la ROM no arrancó: etapa {etapa:#010x}")));
        }
        self.publicar_buferes();
        Ok(())
    }

    fn indice(&self, fila: usize, cola: usize) -> u16 {
        // SEGURIDAD: cualquier contenido es un `u16`.
        unsafe { self.indices.leer(fila + cola * 2) }
    }

    fn fijar_indice(&self, fila: usize, cola: usize, v: u16) {
        self.indices.escribir(fila + cola * 2, v);
    }

    fn poner_indices_en_cero(&self) {
        for fila in [TR_HIA, TR_TIA, CR_HIA, CR_TIA] {
            self.fijar_indice(fila, 0, 0);
            self.fijar_indice(fila, 1, 0);
        }
    }

    /// Le da al chip un búfer de vuelta más.
    fn publicar_bufer(&self) {
        let i = self.indice(TR_HIA, 1) % COLAS_VUELTA;
        let d = usize::from(i) * 16;
        self.frbds.escribir(d, u32::from(i));
        self.frbds.escribir(d + 4, 0u32);
        self.frbds.escribir(d + 8, self.vuelta.bus_en(usize::from(i) * BUFER));
        let siguiente = (i + 1) % COLAS_VUELTA;
        dma::publicar();
        self.fijar_indice(TR_HIA, 1, siguiente);
        dma::barrera();
        self.escribir(TIMBRE, u32::from(siguiente) | (TIMBRE_VUELTA << 16));
    }

    fn publicar_buferes(&self) {
        for _ in 0..COLAS_VUELTA - 3 {
            self.publicar_bufer();
        }
    }

    /// Tras un cambio de etapa las colas empiezan de cero.
    fn rearmar(&self) {
        self.poner_indices_en_cero();
        self.publicar_buferes();
    }

    fn recoger_envios(&mut self) {
        let hasta = self.indice(CR_HIA, 0);
        if hasta != self.indice(CR_TIA, 0) && hasta < COLAS_IDA {
            self.fijar_indice(CR_TIA, 0, hasta);
            self.enviados = self.enviados.wrapping_add(1);
        }
    }

    fn recibir(&mut self) {
        for _ in 0..COLAS_VUELTA {
            let hasta = self.indice(CR_HIA, 1);
            let i = self.indice(CR_TIA, 1);
            if i == hasta || hasta >= COLAS_VUELTA || i >= COLAS_VUELTA {
                return;
            }
            dma::recoger();
            let marca = self.hechos_vuelta.leer32(usize::from(i) * 4) & 0xffff;
            if marca >= u32::from(COLAS_VUELTA) {
                self.averia = Some(format!("el chip devolvió un búfer que no existe: {marca}"));
                return;
            }
            let base = marca as usize * BUFER;
            let largo = (self.vuelta.leer64(base) & 0xffff) as usize;
            if (5..=BUFER - 8).contains(&largo) {
                let mut datos = vec![0u8; largo];
                self.vuelta.copiar_de(base + 8, &mut datos);
                self.paquete(&datos);
            }
            self.publicar_bufer();
            self.fijar_indice(CR_TIA, 1, (i + 1) % COLAS_VUELTA);
        }
    }

    /// Cuatro bytes de clase y el paquete HCI.
    fn paquete(&mut self, datos: &[u8]) {
        let (Some(&[clase, 0, 0, 0]), Some(cuerpo)) = (datos.get(..4), datos.get(4..)) else { return };
        let Some(tipo) = TipoHci::de(clase).filter(|&t| t != TipoHci::Orden) else { return };
        let Some(entero) = tipo.largo_total(cuerpo).and_then(|n| cuerpo.get(..n)) else { return };
        if tipo == TipoHci::Evento {
            match entero {
                // Depuración del cargador y de la operativa.
                [0xff, _, 0x97, ..] => return,
                // Arrancó la operativa: hay que pedirle D0.
                [0xff, _, 0x02, ..] if self.vida == Vida::ReinicioIntel && self.leer(ETAPA) & EN_OPERATIVA != 0 => {
                    self.escribir(DORMIR, 0);
                    self.vida = Vida::EsperandoD0;
                }
                _ => {}
            }
        }
        self.llegados.push_back(PaqueteHci { tipo, datos: entero.to_vec() });
    }

    fn cambio_de_etapa(&mut self) {
        let etapa = self.leer(ETAPA);
        if etapa & (ABORTADA | BLOQUEADA) != 0 {
            self.averia = Some(format!("el chip se detuvo: etapa de arranque {etapa:#010x}"));
            return;
        }
        self.gp0 = self.gp0.wrapping_add(1);
        match self.vida {
            Vida::Rom => self.vida = Vida::Cargando,
            Vida::ReinicioIntel if etapa & EN_OPERATIVA != 0 => self.rearmar(),
            Vida::ReinicioIntel if etapa & EN_INTERMEDIA != 0 => {
                self.vida = Vida::Cargando;
                self.rearmar();
            }
            Vida::EsperandoD0 => self.vida = Vida::D0,
            Vida::ReinicioHci => {
                self.vida = Vida::D0;
                self.rearmar();
            }
            Vida::D0 if etapa & D3_LISTO != 0 => self.vida = Vida::D3,
            Vida::D3 if etapa & D3_LISTO == 0 => {
                self.vida = Vida::D0;
                self.rearmar();
            }
            _ => {}
        }
    }

    /// Atiende las causas pendientes, con o sin interrupción.
    fn atender_causas(&mut self) {
        let datos = self.leer(CAUSAS_DATOS);
        let chip = self.leer(CAUSAS_CHIP);
        if datos == u32::MAX && chip == u32::MAX {
            self.ausente = true;
            return;
        }
        if datos == 0 && chip == 0 {
            return;
        }
        self.escribir(CAUSAS_DATOS, datos);
        self.escribir(CAUSAS_CHIP, chip);
        self.recoger_envios();
        self.recibir();
        if chip & (EXCEPCION | VOLCADO) != 0 {
            self.averia = Some(format!(
                "el chip avisó de un fallo: causas {chip:#010x}, etapa {:#010x}",
                self.leer(ETAPA)
            ));
        }
        if chip & GP0 != 0 {
            self.cambio_de_etapa();
        }
        self.escribir(REARMAR, 1);
    }

    fn esperar_hasta(&mut self, ms: u32, que: &str, listo: impl Fn(&Pcie) -> bool) -> Result<(), Fallo> {
        let fin = monotonico().saturating_add(i64::from(ms).saturating_mul(1_000_000));
        loop {
            self.atender_causas();
            if listo(self) {
                return Ok(());
            }
            if self.ausente {
                return Err(Fallo::ausente("el Bluetooth PCIe"));
            }
            if monotonico() >= fin {
                return Err(Fallo::plazo(&format!("{que} (etapa {:#010x})", self.leer(ETAPA))));
            }
            espera::pausa_ms(1);
        }
    }

    fn esperar_gp0(&mut self, antes: u32, ms: u32, que: &str) -> Result<(), Fallo> {
        self.esperar_hasta(ms, que, |p| p.gp0 != antes)
    }

    fn mandar(&mut self, tipo: TipoHci, datos: &[u8]) -> Result<(), Fallo> {
        if self.vida == Vida::EsperandoD0 {
            self.esperar_hasta(2000, "que entre en D0", |p| p.vida == Vida::D0)?;
        }
        // Los dos reinicios cambian de etapa y lo avisan.
        let reinicio = match datos {
            [0x01, 0xfc, ..] if tipo == TipoHci::Orden => Some(Vida::ReinicioIntel),
            [0x03, 0x0c, ..] if tipo == TipoHci::Orden => Some(Vida::ReinicioHci),
            _ => None,
        };
        if let Some(vida) = reinicio {
            self.vida = vida;
        }
        let i = self.indice(TR_HIA, 0) % COLAS_IDA;
        let base = usize::from(i) * BUFER;
        self.ida.copiar_a(base, &[tipo as u8, 0, 0, 0]);
        self.ida.copiar_a(base + 4, datos);
        let mut tfd = [0u8; 16];
        tfd[1..3].copy_from_slice(&((datos.len() + 4) as u16).to_le_bytes());
        tfd[4..12].copy_from_slice(&self.ida.bus_en(base).to_le_bytes());
        self.tfds.copiar_a(usize::from(i) * 16, &tfd);
        let (antes_gp0, antes_enviados) = (self.gp0, self.enviados);
        let siguiente = (i + 1) % COLAS_IDA;
        dma::publicar();
        self.fijar_indice(TR_HIA, 0, siguiente);
        dma::barrera();
        self.escribir(TIMBRE, u32::from(siguiente));
        self.esperar_hasta(500, "que el chip tome el paquete", |p| p.enviados != antes_enviados)?;
        if reinicio.is_some() {
            self.esperar_gp0(antes_gp0, 3000, "el cambio de etapa tras el reinicio")?;
        }
        Ok(())
    }

    /// Pide D0 o D3 y comprueba que llegó.
    fn pedir_energia(&mut self, estado: u32) -> Result<(), Fallo> {
        let dormido = estado != 0;
        for _ in 0..3 {
            let antes = self.gp0;
            self.escribir(DORMIR, estado);
            let _ = self.esperar_gp0(antes, 200, "el cambio de energía");
            if (self.leer(ETAPA) & D3_LISTO != 0) == dormido {
                if !dormido && self.vida != Vida::D0 {
                    self.rearmar();
                }
                self.vida = if dormido { Vida::D3 } else { Vida::D0 };
                return Ok(());
            }
        }
        Err(Fallo::plazo(&format!("el estado de energía {estado} (etapa {:#010x})", self.leer(ETAPA))))
    }

    fn entregar(&mut self) -> Novedades {
        Novedades { paquetes: self.llegados.drain(..).collect(), averia: self.averia.take() }
    }
}

impl Enlace for Pcie {
    fn transporte(&self) -> Transporte {
        Transporte::Pcie
    }

    fn capacidades(&self) -> Capacidades {
        Capacidades { voz: true, iso: true, despierta: false }
    }

    fn enviar(&mut self, tipo: TipoHci, datos: &[u8]) -> Result<(), ErrorEnvio> {
        if self.ausente {
            return Err(ErrorEnvio::Ausente);
        }
        if self.suspendido {
            return Err(ErrorEnvio::Suspendido);
        }
        if datos.len() > BUFER - 4 || tipo == TipoHci::Evento {
            return Err(ErrorEnvio::Medida);
        }
        self.mandar(tipo, datos).map_err(|e| {
            self.averia = Some(e.texto);
            ErrorEnvio::Ausente
        })?;
        // Lo que llegó mientras se esperaba sale en la siguiente atención.
        if !self.llegados.is_empty() {
            let _ = self.avisos.avisar(0, [0; 4]);
        }
        Ok(())
    }

    fn esperar(&mut self, plazo_ms: u32) -> Result<Option<PaqueteHci>, Fallo> {
        let fin = monotonico().saturating_add(i64::from(plazo_ms).saturating_mul(1_000_000));
        loop {
            self.atender_causas();
            if let Some(p) = self.llegados.pop_front() {
                return Ok(Some(p));
            }
            if self.ausente {
                return Err(Fallo::ausente("el Bluetooth PCIe"));
            }
            if monotonico() >= fin {
                return Ok(None);
            }
            espera::pausa_ms(1);
        }
    }

    fn arrancar(&mut self) -> Result<(), Fallo> {
        self.avisos.avisar(0, [0; 4])
    }

    fn detener(&mut self) {}

    fn atender(&mut self, _numero: u32, _paquete: &Paquete) -> Novedades {
        if !self.suspendido && !self.ausente {
            self.atender_causas();
            if let Err(e) = self.vectores.confirmar(0) {
                self.averia = Some(e.texto);
            }
        }
        self.entregar()
    }

    fn suspender(&mut self, despertar: bool) -> Vec<String> {
        // D3 caliente si tiene que seguir atento; si no, frío.
        let notas = match self.pedir_energia(if despertar { 2 } else { 3 }) {
            Ok(()) => Vec::new(),
            Err(e) => vec![e.texto],
        };
        self.suspendido = true;
        notas
    }

    fn reanudar(&mut self) -> Result<(), Fallo> {
        self.suspendido = false;
        self.aparato.bus_maestro(true).con("encender el bus maestro al reanudar")?;
        if self.leer(ETAPA) & EN_OPERATIVA == 0 || self.pedir_energia(0).is_err() {
            // Sin corriente se pierde el firmware: se recupera entero.
            self.averia = Some(String::from("el chip perdió el firmware al suspender"));
        }
        self.avisos.avisar(0, [0; 4])
    }

    fn reiniciar(&mut self) -> Result<(), Fallo> {
        self.averia = None;
        self.encender()
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    fn describir(&self) -> String {
        format!("PCIe 8086:{:04x}", self.modelo)
    }
}

impl Drop for Pcie {
    fn drop(&mut self) {
        // El chip deja de escribir en la memoria antes de que se suelte.
        let _ = self.parar();
        let _ = self.aparato.bus_maestro(false);
    }
}
