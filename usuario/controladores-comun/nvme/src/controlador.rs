//! El controlador: encenderlo, armar sus colas, darle memoria, ahorrar, apagarlo
//! en orden y volver a levantarlo cuando falla.
//!
//! Lo usa un solo hilo. Las órdenes propias se hacen esperando (`sincronica`);
//! las del servicio van y vienen por `ordenes`. Lo que una terminación obliga a
//! hacer (leer un registro, buscar espacios, reiniciar) no se hace al recogerla
//! sino después, en `atender_tareas`, donde sí se puede esperar.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::arch::x86_64::__cpuid_count;

use biblioteca::tiempo::{Duracion, Instante, pared};
use controlador::familias::Comun;
use controlador::familias::almacenamiento::{Ahorro, Novedades, Reanudacion};
use controlador::modulo::Diario;
use controlador::pci::{Coherente, Dma, Registros, Tramos};
use controlador::{Causa, Fallo, espera};

use crate::cola::Cola;
use crate::datos::{Capacidades, IdControlador, LimitesNvm, Sqe, TODOS, VERSION_1_2, admin, caracteristica, cc, cns, csts, es, reg, registro};
use crate::enlace::Enlace;
use crate::espacios::Espacio;
use crate::ordenes::{Destino, FICHAS, FICHAS_ADMIN, FICHAS_ES, Falla, Ficha, Interna};
use crate::rarezas::{Rarezas, bit};
use crate::{byte, estados, le32};

pub(crate) const PAGINA: usize = 4096;
/// Colas de E/S como mucho; con menos procesadores, una por cada uno.
const MAX_COLAS: usize = 16;
const ENTRADAS_ADMIN: u16 = 32;
const ENTRADAS_ES: u32 = 256;
/// Lo que puede tardar una orden propia.
pub(crate) const PLAZO_ADMIN_MS: u64 = 60_000;
const PLAZO_VACIAR_MS: u64 = 60_000;
/// Cuánto se espera un apagado ordenado, como poco y como mucho.
const APAGADO_US: (u64, u64) = (5_000_000, 60_000_000);
/// Memoria del equipo que se le presta como mucho, y el trozo mayor.
const MAX_MEMORIA: u64 = 128 << 20;
const TROZO_MEMORIA: u64 = 4 << 20;
const VUELTAS_TAREAS: usize = 32;

/// Memoria del equipo prestada al aparato (HMB).
struct Prestada {
    trozos: Vec<Coherente>,
    tabla: Coherente,
    paginas: u32,
}

pub struct Nvme {
    pub(crate) enlace: Box<dyn Enlace>,
    pub(crate) rarezas: Rarezas,
    pub(crate) diario: Diario,
    pub(crate) dma: Dma,
    pub(crate) cap: Capacidades,
    pub(crate) version: u32,
    pub(crate) id: IdControlador,
    pub(crate) limites_nvm: LimitesNvm,
    pub(crate) cache_puesta: bool,
    /// La 0 es la de administración.
    pub(crate) colas: Vec<Cola>,
    vectores: u32,
    pub(crate) fichas: Vec<Ficha>,
    /// Cuántas fichas de E/S se usan.
    pub(crate) fichas_es: usize,
    /// Una página por ficha, para su lista de direcciones.
    pub(crate) listas: Tramos,
    /// Los datos de las órdenes propias, que van de a una.
    pub(crate) pagina: Coherente,
    prestada: Option<Prestada>,
    ahorro: Ahorro,
    pub(crate) espacios: Vec<Espacio>,
    pub(crate) siguiente: u32,
    pub(crate) turno: usize,
    pub(crate) novedades: Novedades,
    /// Lo que contestó la orden propia en curso.
    pub(crate) esperado: Option<(u64, u16)>,
    pub(crate) pendientes: VecDeque<Box<Interna>>,
    pub(crate) fallidas: VecDeque<Falla>,
    pub(crate) eventos: VecDeque<u32>,
    pub(crate) por_escanear: bool,
    /// Rechazó el pedido de avisos.
    pub(crate) sin_eventos: bool,
    pub(crate) por_reiniciar: Option<String>,
    en_tareas: bool,
    /// Está activando un firmware: hasta cuándo se lo espera.
    pub(crate) pausa: Option<Instante>,
    /// Encendido y con sus colas de administración andando.
    pub(crate) activo: bool,
    pub(crate) suspendido: bool,
    pub(crate) ausente: bool,
    /// No hubo forma de recuperarlo.
    pub(crate) caido: bool,
    pub(crate) recuperaciones: u64,
    pub(crate) interrupciones: u64,
    pub(crate) sueltas: u64,
}

/// Procesadores lógicos del equipo (CPUID, hoja 0xB o la 1).
fn procesadores() -> usize {
    let maximo = __cpuid_count(0, 0).eax;
    let mut n = __cpuid_count(1, 0).ebx >> 16 & 0xff;
    if maximo >= 0xb {
        for nivel in 0..8 {
            let r = __cpuid_count(0xb, nivel);
            if r.ecx >> 8 & 0xff == 0 {
                break;
            }
            n = n.max(r.ebx & 0xffff);
        }
    }
    n.max(1) as usize
}

impl Nvme {
    /// Enciende el controlador y anuncia sus espacios de nombres.
    pub fn abrir(enlace: Box<dyn Enlace>, rarezas: Rarezas, diario: Diario) -> Result<Nvme, Fallo> {
        enlace.despertar()?;
        if enlace.registros().ausente(reg::CSTS) {
            return Err(Fallo::ausente("leer el estado del controlador NVMe"));
        }
        let dma = enlace.dma(if rarezas.tiene(bit::BITS_48) { 48 } else { 64 })?;
        let listas = dma.tramos(FICHAS * PAGINA)?;
        let pagina = dma.coherente(PAGINA)?;
        let mut n = Nvme {
            enlace,
            rarezas,
            diario,
            dma,
            cap: Capacidades::default(),
            version: 0,
            id: IdControlador::default(),
            limites_nvm: LimitesNvm::default(),
            cache_puesta: false,
            colas: Vec::new(),
            vectores: 0,
            fichas: (0..FICHAS).map(|_| Ficha::default()).collect(),
            fichas_es: 0,
            listas,
            pagina,
            prestada: None,
            ahorro: Ahorro::ComoEstaba,
            espacios: Vec::new(),
            siguiente: 1,
            turno: 0,
            novedades: Novedades::default(),
            esperado: None,
            pendientes: VecDeque::new(),
            fallidas: VecDeque::new(),
            eventos: VecDeque::new(),
            por_escanear: true,
            sin_eventos: false,
            por_reiniciar: None,
            en_tareas: false,
            pausa: None,
            activo: false,
            suspendido: false,
            ausente: false,
            caido: false,
            recuperaciones: 0,
            interrupciones: 0,
            sueltas: 0,
        };
        n.encender()?;
        n.atender_tareas();
        Ok(n)
    }

    pub(crate) fn registros(&self) -> &Registros {
        self.enlace.registros()
    }

    pub(crate) fn csts(&self) -> u32 {
        self.registros().leer32(reg::CSTS)
    }

    // --- Encender y detener --------------------------------------------------------------------

    /// Le corta el acceso a la memoria a un aparato que no obedece.
    pub(crate) fn aislar(&mut self) {
        self.activo = false;
        if let Err(f) = self.enlace.bus_maestro(false).and_then(|_| self.enlace.esperar_quieto()) {
            self.diario.avisar(format!("al cortarle el acceso a la memoria: {}", f));
        }
    }

    /// Lo apaga de golpe. Al volver, haya podido o no, ya no toca la memoria: las
    /// órdenes que tenía quedan para repetir.
    fn detener(&mut self) -> Result<(), Fallo> {
        self.activo = false;
        let r = self.enlace.registros();
        let control = r.leer32(reg::CC);
        let hecho = if control == u32::MAX {
            Err(Fallo::ausente("apagar el controlador"))
        } else {
            if control & cc::ENCENDIDO != 0 {
                r.escribir32(reg::CC, control & !(cc::ENCENDIDO | cc::APAGAR_MASCARA));
                if self.rarezas.tiene(bit::ESPERAR) {
                    espera::pausa_ms(2300);
                }
            }
            let plazo = Capacidades::de(r.leer64_partido(reg::CAP)).plazo_ms.max(500) * 1000;
            // Con todo en unos el bit LISTO está puesto: un ausente vence el plazo.
            espera::exigir("apagar el controlador (CSTS.RDY = 0)", plazo, || r.leer32(reg::CSTS) & csts::LISTO == 0)
        };
        if hecho.is_err() {
            self.aislar();
        }
        self.recoger_perdidas();
        self.por_reiniciar = None;
        self.esperado = None;
        self.eventos.clear();
        self.pausa = None;
        hecho
    }

    /// De cualquier estado a listo para trabajar, con todas sus colas.
    fn encender(&mut self) -> Result<(), Fallo> {
        if let Err(f) = self.detener() {
            if f.causa == Causa::Ausente || self.registros().ausente(reg::CSTS) {
                return Err(Fallo::ausente("encender el controlador"));
            }
            self.diario.avisar(format!("{}; se reinicia la función PCI", f));
            self.vectores = 0;
            self.enlace.reiniciar()?;
            self.detener()?;
        }
        if self.vectores == 0 {
            let quiere = if self.rarezas.tiene(bit::UN_VECTOR) { 1 } else { 1 + procesadores().min(MAX_COLAS) as u32 };
            self.vectores = self.enlace.pedir_vectores(quiere, self.rarezas.tiene(bit::SIN_MSI))?;
        }
        let r = self.enlace.registros();
        self.cap = Capacidades::de(r.leer64_partido(reg::CAP));
        self.version = r.leer32(reg::VERSION);
        if self.cap.pagina_minima > 12 {
            return Err(Fallo::no_soportado(&format!("un NVMe con páginas de {} KiB o más", 1u64 << (self.cap.pagina_minima - 10))));
        }
        let juego = match (self.cap.nvm, self.cap.otros_juegos, self.cap.solo_admin) {
            (false, true, _) => cc::CSS_CSI,
            (false, false, true) => cc::CSS_SOLO_ADMIN,
            _ => 0,
        };
        let mut plazo_ms = self.cap.plazo_ms.max(500);
        if self.cap.crwms && r.largo() >= reg::CRTO + 4 {
            plazo_ms = plazo_ms.max(u64::from(r.leer32(reg::CRTO) & 0xffff) * 500);
        }

        match self.colas.first_mut() {
            Some(c) => c.limpiar(),
            None => self.colas.push(Cola::nueva(&self.dma, 0, ENTRADAS_ADMIN, 64, self.cap.paso_timbre)?),
        }
        let (ordenes, terminaciones) = (self.colas[0].bus_ordenes(), self.colas[0].bus_terminaciones());
        self.enlace.bus_maestro(true)?;
        let r = self.enlace.registros();
        let medida = u32::from(ENTRADAS_ADMIN - 1);
        r.escribir32(reg::AQA, medida << 16 | medida);
        r.escribir64_partido(reg::ASQ, ordenes);
        r.escribir64_partido(reg::ACQ, terminaciones);
        // Páginas de 4 KiB (MPS = 0) y turnos iguales entre las colas (AMS = 0).
        let control = juego | cc::ENTRADAS;
        r.escribir32(reg::CC, control);
        r.escribir32(reg::CC, control | cc::ENCENDIDO);
        let mut estado = 0;
        espera::hasta(plazo_ms * 1000, || {
            estado = r.leer32(reg::CSTS);
            estado & (csts::LISTO | csts::FATAL) != 0
        });
        if estado == u32::MAX {
            return Err(Fallo::ausente("encender el controlador"));
        }
        if estado & csts::FATAL != 0 || estado & csts::LISTO == 0 {
            return Err(Fallo::plazo(&format!("encender el controlador en {} ms (CSTS = {:#x})", plazo_ms, estado)));
        }
        self.activo = true;
        self.configurar()
    }

    fn configurar(&mut self) -> Result<(), Fallo> {
        let datos = self.identificar(cns::CONTROLADOR, 0).map_err(|f| f.en("IDENTIFY del controlador"))?;
        self.id = IdControlador::de(&datos);
        self.rarezas.sumar_modelo(&self.id);
        if matches!(self.id.tipo, 2 | 3) || self.cap.solo_admin && !self.cap.nvm {
            return Err(Fallo::no_soportado("un controlador NVMe que no hace E/S"));
        }
        if self.version >= 0x0002_0000 {
            match self.identificar(cns::CONTROLADOR_NVM, 0) {
                Ok(b) => self.limites_nvm = LimitesNvm::de(&b),
                Err(f) => self.diario.anotar(format!("sin límites propios del juego NVM: {}", f)),
            }
        }
        self.crear_colas()?;

        if self.id.demoras[0] != 0 {
            // Pide que diga cuánto esperar antes de repetir una orden (ACRE).
            let mut b = [0u8; 512];
            b[0] = 1;
            self.probar("las demoras de reintento", caracteristica::COMPORTAMIENTO, 0, Some(&b));
        }
        if self.id.lleva_hora {
            let ms = u64::try_from(pared()).unwrap_or(0) / 1_000_000;
            let mut b = [0u8; 8];
            b[..6].copy_from_slice(&ms.to_le_bytes()[..6]);
            self.probar("la hora", caracteristica::HORA, 0, Some(&b));
        }
        self.prestar_memoria();
        if self.id.apst
            && let Err(f) = self.poner_ahorro(self.ahorro)
        {
            self.diario.anotar(format!("no se pudo poner el ahorro de energía: {}", f));
        }
        // Los avisos de salud (bits 0-4) y, si los da, los de cambios en los
        // espacios de nombres y de activación de firmware.
        self.probar("los avisos", caracteristica::EVENTOS, 0x1f | self.id.eventos & (1 << 8 | 1 << 9), None);
        self.cache_puesta = self.id.cache
            && match self.sincronica(0, Sqe::nueva(admin::PREGUNTAR, 0).con(10, caracteristica::CACHE), PLAZO_ADMIN_MS) {
                Ok(v) => v & 1 != 0,
                Err(f) => {
                    self.diario.anotar(format!("no dice si su caché está puesta, se la da por puesta: {}", f));
                    true
                }
            };
        match &self.por_reiniciar {
            Some(m) => Err(Fallo::nuevo(Causa::PlazoVencido, format!("al configurar el controlador: {}", m))),
            None => Ok(()),
        }
    }

    fn crear_colas(&mut self) -> Result<(), Fallo> {
        let mut quiere = procesadores().min(MAX_COLAS);
        if self.rarezas.tiene(bit::IDS_COMPARTIDOS | bit::DE_A_UNA) {
            quiere = 1;
        }
        // Los timbres de todas tienen que caber en el BAR.
        let caben = (self.registros().largo().saturating_sub(reg::TIMBRES) / self.cap.paso_timbre / 2).saturating_sub(1);
        quiere = quiere.min(caben).max(1);
        let pide = (quiere - 1) as u32;
        let dio = self.poner(caracteristica::COLAS, pide << 16 | pide, None).map_err(|f| f.en("pedir las colas de E/S"))?;
        quiere = quiere.min((dio & 0xffff) as usize + 1).min((dio >> 16) as usize + 1);

        let mut entradas = self.cap.entradas.min(ENTRADAS_ES);
        if self.rarezas.tiene(bit::COLA_64) && self.cap.entradas == 1 {
            entradas = 64;
        }
        if self.rarezas.tiene(bit::DE_A_UNA) {
            entradas = 2;
        }
        if self.rarezas.tiene(bit::IDS_COMPARTIDOS) {
            entradas = entradas.max(FICHAS_ADMIN as u32 + 2);
        }
        let entradas = entradas.max(2) as u16;
        let paso = if self.rarezas.tiene(bit::ENTRADAS_128) { 128 } else { 64 };
        let mut hechas = 0;
        for n in 1..=quiere {
            match self.crear_par(n, entradas, paso) {
                Ok(()) => hechas = n,
                Err(f) if n > 1 && self.por_reiniciar.is_none() => {
                    self.diario.anotar(format!("quedan {} colas de E/S: {}", hechas, f));
                    break;
                }
                Err(f) => return Err(f.en("crear las colas de E/S")),
            }
        }
        // Las que sobran no las conoce el aparato.
        self.colas.truncate(1 + hechas);
        let en_cola = usize::from(entradas) - 1;
        self.fichas_es = if self.rarezas.tiene(bit::IDS_COMPARTIDOS) { en_cola - FICHAS_ADMIN } else { en_cola * hechas }.min(FICHAS_ES);
        Ok(())
    }

    fn crear_par(&mut self, n: usize, entradas: u16, paso: usize) -> Result<(), Fallo> {
        match self.colas.get_mut(n) {
            Some(c) if c.entradas == entradas => c.limpiar(),
            _ => {
                self.colas.truncate(n);
                self.colas.push(Cola::nueva(&self.dma, n as u16, entradas, paso, self.cap.paso_timbre)?);
            }
        }
        let vector = if self.vectores <= 1 { 0 } else { 1 + (n as u32 - 1) % (self.vectores - 1) };
        let c = &mut self.colas[n];
        c.vector = vector;
        let (ordenes, terminaciones) = (c.bus_ordenes(), c.bus_terminaciones());
        let cual = u32::from(entradas - 1) << 16 | n as u32;
        // Contigua (bit 0) y, la de terminaciones, con interrupción (bit 1).
        let cq = Sqe::nueva(admin::CREAR_CQ, 0).prp(terminaciones, 0).con(10, cual).con(11, vector << 16 | 3);
        self.sincronica(0, cq, PLAZO_ADMIN_MS)?;
        let prioridad = if self.rarezas.tiene(bit::PRIORIDAD_MEDIA) { 2 << 1 } else { 0 };
        let sq = Sqe::nueva(admin::CREAR_SQ, 0).prp(ordenes, 0).con(10, cual).con(11, (n as u32) << 16 | prioridad | 1);
        if let Err(f) = self.sincronica(0, sq, PLAZO_ADMIN_MS) {
            let _ = self.sincronica(0, Sqe::nueva(admin::BORRAR_CQ, 0).con(10, n as u32), PLAZO_ADMIN_MS);
            return Err(f);
        }
        Ok(())
    }

    /// Le presta la memoria que pide un aparato sin memoria propia. Se declara
    /// siempre como nueva: tras dormir puede no tener lo que él dejó.
    fn prestar_memoria(&mut self) {
        if self.id.memoria == 0 || self.version < VERSION_1_2 {
            return;
        }
        if self.prestada.is_none() {
            match self.reservar_memoria() {
                Ok(p) => self.prestada = Some(p),
                Err(f) => {
                    self.diario.anotar(format!("sin memoria del equipo para el aparato: {}", f));
                    return;
                }
            }
        }
        let Some(p) = &self.prestada else { return };
        let (bus, cuantos, paginas) = (p.tabla.bus(), p.trozos.len() as u32, p.paginas);
        let orden = Sqe::nueva(admin::PONER, 0)
            .con(10, caracteristica::MEMORIA)
            .con(11, 1)
            .con(12, paginas)
            .con(13, bus as u32)
            .con(14, (bus >> 32) as u32)
            .con(15, cuantos);
        match self.sincronica(0, orden, PLAZO_ADMIN_MS) {
            Ok(_) => self.diario.anotar(format!("se le prestan {} KiB de memoria del equipo en {} trozos", u64::from(paginas) * 4, cuantos)),
            Err(f) => {
                self.diario.anotar(format!("no aceptó la memoria del equipo: {}", f));
                // Con un plazo vencido puede estar usándola igual: se suelta con
                // el controlador ya detenido, junto con él.
                if self.por_reiniciar.is_none() {
                    self.prestada = None;
                }
            }
        }
    }

    fn reservar_memoria(&self) -> Result<Prestada, Fallo> {
        let quiere = (u64::from(self.id.memoria) * PAGINA as u64).min(MAX_MEMORIA);
        let minimo = u64::from(self.id.memoria_minima) * PAGINA as u64;
        if minimo > MAX_MEMORIA {
            return Err(Fallo::no_soportado(&format!("prestarle los {} MiB que exige", minimo >> 20)));
        }
        // La tabla es de una página: 256 trozos de 16 bytes.
        let maximo = match self.id.memoria_trozos {
            0 => 256,
            n => usize::from(n).min(256),
        };
        let menor = (u64::from(self.id.memoria_trozo) * PAGINA as u64).max(PAGINA as u64);
        let mut trozo = TROZO_MEMORIA.max(menor).min(quiere.max(menor));
        let tabla = self.dma.coherente(PAGINA)?;
        let (mut trozos, mut total) = (Vec::<Coherente>::new(), 0u64);
        while total < quiere && trozos.len() < maximo {
            let largo = trozo.min(quiere - total).max(menor);
            match self.dma.coherente(largo as usize) {
                Ok(c) => {
                    let paginas = (c.largo() / PAGINA) as u32;
                    let d = trozos.len() * 16;
                    tabla.escribir(d, c.bus());
                    tabla.escribir(d + 8, paginas);
                    total += c.largo() as u64;
                    trozos.push(c);
                }
                // Si no hay un trozo así de grande seguido, uno menor.
                Err(_) if trozo / 2 >= menor && trozo > 64 * 1024 => trozo /= 2,
                Err(f) if total < minimo.max(1) => return Err(f),
                Err(_) => break,
            }
        }
        if total < minimo {
            return Err(Fallo::nuevo(Causa::NoSoportado, format!("se juntaron {} KiB y exige {}", total >> 10, minimo >> 10)));
        }
        Ok(Prestada { trozos, tabla, paginas: (total / PAGINA as u64) as u32 })
    }

    // --- Órdenes propias -------------------------------------------------------------------------

    /// Manda una orden y espera a que termine. Los datos van en `self.pagina`.
    pub(crate) fn sincronica(&mut self, cola: usize, orden: Sqe, plazo_ms: u64) -> Result<u64, Fallo> {
        if let Some(m) = &self.por_reiniciar {
            return Err(Fallo::nuevo(Causa::Protocolo, format!("primero hay que reiniciar el controlador: {}", m)));
        }
        if !self.activo {
            return Err(Fallo::nuevo(Causa::Protocolo, "el controlador está apagado"));
        }
        let limite = Instante::ahora() + Duracion::desde_ms(plazo_ms);
        // Si las órdenes del servicio llenaron la cola, sale una enseguida.
        let ficha = loop {
            match self.ficha_libre(cola) {
                Some(f) => break f,
                None if limite.vencido() => return Err(Fallo::nuevo(Causa::Lleno, "no se libera lugar para una orden propia")),
                None => {
                    self.procesar(cola);
                    espera::pausa_us(100);
                }
            }
        };
        self.esperado = None;
        self.lanzar(cola, ficha, orden, Destino::Propia, plazo_ms);
        self.colas[cola].avisar(self.enlace.registros());
        let mut pausa_us = 5;
        loop {
            self.procesar(cola);
            if let Some((resultado, estado)) = self.esperado.take() {
                return if estados::codigo(estado) == 0 { Ok(resultado) } else { Err(Fallo::nuevo(Causa::Rechazado, estados::describir(estado))) };
            }
            let e = self.csts();
            if e == u32::MAX {
                self.por_reiniciar = Some(String::from("dejó de responder"));
                return Err(Fallo::ausente("esperar una orden propia"));
            }
            let motivo = if e & csts::FATAL != 0 {
                "error fatal del controlador (CSTS.CFS)"
            } else if limite.vencido() {
                "no terminó una orden propia a tiempo"
            } else {
                espera::pausa_us(pausa_us);
                pausa_us = (pausa_us * 2).min(1000);
                continue;
            };
            // La página puede seguir en uso: hasta el reinicio no hay otra propia.
            let texto = format!("{} (orden {:#04x})", motivo, orden.0[0] & 0xff);
            self.por_reiniciar = Some(texto.clone());
            return Err(Fallo::nuevo(Causa::PlazoVencido, texto));
        }
    }

    fn copia(&self, largo: usize) -> Vec<u8> {
        let mut b = alloc::vec![0u8; largo.min(PAGINA)];
        self.pagina.copiar_de(0, &mut b);
        b
    }

    pub(crate) fn identificar(&mut self, que: u32, espacio: u32) -> Result<Vec<u8>, Fallo> {
        self.pagina.poner_cero(0, PAGINA);
        let orden = Sqe::nueva(admin::IDENTIFICAR, espacio).prp(self.pagina.bus(), 0).con(10, que);
        self.sincronica(0, orden, PLAZO_ADMIN_MS)?;
        Ok(self.copia(PAGINA))
    }

    /// Lee un registro interno, hasta una página.
    pub(crate) fn leer_registro(&mut self, cual: u8, largo: usize) -> Result<Vec<u8>, Fallo> {
        let largo = largo.clamp(4, PAGINA).next_multiple_of(4);
        self.pagina.poner_cero(0, PAGINA);
        let orden = orden_registro(cual, largo).prp(self.pagina.bus(), 0);
        self.sincronica(0, orden, PLAZO_ADMIN_MS)?;
        Ok(self.copia(largo))
    }

    /// Cambia una característica.
    fn poner(&mut self, cual: u32, valor: u32, datos: Option<&[u8]>) -> Result<u32, Fallo> {
        let mut orden = Sqe::nueva(admin::PONER, 0).con(10, cual).con(11, valor);
        if let Some(d) = datos {
            self.pagina.poner_cero(0, PAGINA);
            self.pagina.copiar_a(0, d);
            orden = orden.prp(self.pagina.bus(), 0);
        }
        self.sincronica(0, orden, PLAZO_ADMIN_MS).map(|r| r as u32)
    }

    /// Como `poner`, para lo que no hace falta: si no puede, queda anotado.
    fn probar(&mut self, que: &str, cual: u32, valor: u32, datos: Option<&[u8]>) {
        if let Err(f) = self.poner(cual, valor, datos) {
            self.diario.anotar(format!("no aceptó {}: {}", que, f));
        }
    }

    // --- Energía -----------------------------------------------------------------------------------

    /// Arma la tabla con que el aparato pasa solo, tras un rato sin órdenes, a
    /// estados de menor consumo (APST).
    pub(crate) fn poner_ahorro(&mut self, cuanto: Ahorro) -> Result<(), Fallo> {
        let ultimo = self.id.energia.len().saturating_sub(1);
        let prohibido = |n: usize| n == ultimo && self.rarezas.tiene(bit::SIN_ULTIMO);
        if cuanto == Ahorro::DormirYa {
            let Some(n) = (0..=ultimo).rev().find(|&n| !prohibido(n) && self.id.energia.get(n).is_some_and(|e| !e.trabaja)) else {
                return Err(Fallo::no_soportado("un estado de reposo en este NVMe"));
            };
            // Con la próxima orden vuelve solo al último en que trabajaba.
            return self.poner(caracteristica::ENERGIA, n as u32, None).map(|_| ());
        }
        if !self.id.apst {
            return Err(Fallo::no_soportado("el ahorro automático en este NVMe"));
        }
        let sin_apst = self.rarezas.tiene(bit::SIN_APST);
        if sin_apst && matches!(cuanto, Ahorro::Medio | Ahorro::Maximo) {
            return Err(Fallo::no_soportado("el ahorro automático: este modelo se cuelga con él"));
        }
        let mut tabla = [0u8; 256];
        let quita = cuanto == Ahorro::Ninguno || sin_apst;
        if !quita {
            let mut destino = 0u64;
            for n in (0..=ultimo.min(31)).rev() {
                if destino != 0 {
                    tabla[n * 8..n * 8 + 8].copy_from_slice(&destino.to_le_bytes());
                }
                let Some(e) = self.id.energia.get(n).filter(|e| !e.trabaja) else { continue };
                let us = u64::from(e.entrar_us) + u64::from(e.salir_us);
                let espera_ms = match us {
                    _ if prohibido(n) => continue,
                    0..=15_000 => 100,
                    15_001..=100_000 => 2_000,
                    _ if cuanto == Ahorro::Maximo => (us / 20).clamp(2_000, (1 << 24) - 1),
                    _ => continue,
                };
                destino = (n as u64) << 3 | espera_ms << 8;
            }
        }
        // Va en una página propia en cero: hay modelos que leen 512 bytes.
        self.poner(caracteristica::APST, u32::from(!quita), Some(&tabla))?;
        self.ahorro = cuanto;
        Ok(())
    }

    /// Lo apaga en orden: borra las colas y espera a que guarde lo suyo. Al volver
    /// no toca más la memoria.
    fn apagar(&mut self) -> Result<(), Fallo> {
        let mut hecho = Ok(());
        if self.activo && self.csts() != u32::MAX {
            for codigo in [admin::BORRAR_SQ, admin::BORRAR_CQ] {
                for n in 1..self.colas.len() {
                    if self.sincronica(0, Sqe::nueva(codigo, 0).con(10, n as u32), 5_000).is_err() {
                        break;
                    }
                }
            }
            let r = self.enlace.registros();
            let control = r.leer32(reg::CC);
            r.escribir32(reg::CC, control & !cc::APAGAR_MASCARA | cc::APAGAR);
            let plazo = u64::from(self.id.apagado_us).clamp(APAGADO_US.0, APAGADO_US.1);
            hecho = espera::exigir("el apagado ordenado (CSTS.SHST = 2)", plazo, || r.leer32(reg::CSTS) & csts::APAGADO_MASCARA == csts::APAGADO);
        }
        self.aislar();
        self.recoger_perdidas();
        self.por_reiniciar = None;
        hecho
    }

    // --- Recuperarse ---------------------------------------------------------------------------------

    /// Vuelve a levantar el controlador y repite lo que tenía en curso.
    pub(crate) fn recuperar(&mut self, motivo: &str) -> Result<(), Fallo> {
        self.recuperaciones += 1;
        let estado = self.csts();
        self.diario.avisar(format!("se reinicia el controlador: {} (CSTS = {:#x})", motivo, estado));
        let mut ultimo = Fallo::ausente("reiniciar el controlador");
        for intento in 1..=3 {
            if self.csts() == u32::MAX {
                self.irse(motivo);
                return Err(Fallo::ausente("reiniciar el controlador"));
            }
            match self.encender() {
                Ok(()) => {
                    self.caido = false;
                    self.por_escanear = true;
                    self.diario.avisar(format!("reiniciado al intento {}", intento));
                    return Ok(());
                }
                Err(f) => {
                    self.diario.avisar(format!("intento {} de reinicio: {}", intento, f));
                    ultimo = f;
                }
            }
        }
        let _ = self.detener();
        self.aislar();
        self.caer(&format!("{}; el reinicio falló: {}", motivo, ultimo));
        Err(ultimo)
    }

    /// Lo que quedó por hacer al recoger terminaciones.
    pub(crate) fn atender_tareas(&mut self) {
        if core::mem::replace(&mut self.en_tareas, true) {
            return;
        }
        for _ in 0..VUELTAS_TAREAS {
            if self.ausente || self.caido || self.suspendido {
                break;
            }
            if let Some(m) = self.por_reiniciar.take() {
                // Lo que falló queda dicho y `caer` o `irse` ya avisaron.
                let _ = self.recuperar(&m);
            } else if let Some(f) = self.fallidas.pop_front() {
                self.resolver(f);
            } else if let Some(e) = self.eventos.pop_front() {
                self.evento(e);
            } else if self.pausa.is_none() && core::mem::take(&mut self.por_escanear) {
                self.escanear();
            } else {
                break;
            }
        }
        self.armar_evento();
        self.despedir();
        self.bombear();
        self.en_tareas = false;
    }

    /// Un aviso del aparato. Leer el registro que nombra es lo que permite que
    /// vuelva a avisar de lo mismo.
    fn evento(&mut self, dw0: u32) {
        let (tipo, cual, donde) = (dw0 & 7, (dw0 >> 8 & 0xff) as u8, (dw0 >> 16 & 0xff) as u8);
        match (tipo, cual) {
            (0, _) => {
                self.diario.avisar(format!("el controlador avisa de un error suyo (número {})", cual));
                let _ = self.leer_registro(registro::ERRORES, 64);
                if cual == 3 {
                    self.por_reiniciar = Some(String::from("error interno persistente"));
                }
            }
            (1, _) => match self.leer_registro(registro::SALUD, 512) {
                Ok(b) => self.aviso_salud(byte(&b, 0)),
                Err(f) => self.diario.avisar(format!("avisa de su salud y no deja leerla: {}", f)),
            },
            (2, 0) => {
                let _ = self.leer_registro(registro::ESPACIOS, PAGINA);
                self.por_escanear = true;
            }
            (2, 1) => {
                self.diario.avisar("está activando un firmware nuevo");
                let decimas = u64::from(self.id.activacion).max(100);
                self.pausa = Some(Instante::ahora() + Duracion::desde_ms(decimas * 100));
            }
            _ => {
                self.diario.anotar(format!("aviso de tipo {} número {} (registro {:#04x})", tipo, cual, donde));
                if donde != 0 {
                    let _ = self.leer_registro(donde, 512);
                }
                self.por_escanear = true;
            }
        }
    }

    /// Mira si terminó de activar el firmware.
    pub(crate) fn revisar_pausa(&mut self) {
        let Some(limite) = self.pausa else { return };
        if self.csts() & csts::EN_PAUSA != 0 {
            if limite.vencido() {
                self.por_reiniciar = Some(String::from("no terminó de activar el firmware"));
            }
            return;
        }
        self.pausa = None;
        self.posponer_plazos();
        let _ = self.leer_registro(registro::FIRMWARE, 512);
        if let Ok(b) = self.identificar(cns::CONTROLADOR, 0) {
            self.id = IdControlador::de(&b);
        }
        self.diario.avisar(format!("firmware activado: {}", self.id.firmware));
        self.por_escanear = true;
    }

    pub(crate) fn atender_vector(&mut self, vector: u32) {
        self.interrupciones += 1;
        self.procesar_vector(vector);
        if let Err(f) = self.enlace.confirmar(vector) {
            self.diario.anotar(format!("{}", f));
        }
        // Lo que terminó entre recoger y volver a habilitarla.
        self.procesar_vector(vector);
    }

    fn procesar_vector(&mut self, vector: u32) {
        for n in 0..self.colas.len() {
            if self.colas[n].vector == vector {
                self.procesar(n);
            }
        }
    }
}

/// La orden que lee un registro interno, sin sus datos.
pub(crate) fn orden_registro(cual: u8, largo: usize) -> Sqe {
    let palabras = (largo / 4).saturating_sub(1) as u32;
    Sqe::nueva(admin::LEER_REGISTRO, TODOS).con(10, u32::from(cual) | (palabras & 0xffff) << 16).con(11, palabras >> 16)
}

impl Comun for Nvme {
    fn describir(&self) -> String {
        let v = self.version;
        let mut t = format!(
            "NVMe {}.{}.{} {} (serie {}, firmware {}), {}\n",
            v >> 16,
            v >> 8 & 0xff,
            v & 0xff,
            self.id.modelo,
            self.id.serie,
            self.id.firmware,
            self.enlace.describir()
        );
        let entradas = self.colas.get(1).map_or(0, |c| c.entradas);
        t += &format!("{} colas de E/S de {} entradas, {} órdenes a la vez\n", self.colas.len().saturating_sub(1), entradas, self.fichas_es);
        let prestada = self.prestada.as_ref().map_or(0, |p| u64::from(p.paginas) * 4);
        t += &format!(
            "SGL: {}; memoria prestada: {} KiB; ahorro automático: {}; {} estados de energía\n",
            if self.id.sgl != 0 { "sí" } else { "no" },
            prestada,
            if self.id.apst { "sí" } else { "no" },
            self.id.energia.len()
        );
        if self.rarezas.0 != 0 {
            t += &format!("rarezas: {:#x}\n", self.rarezas.0);
        }
        if self.id.compartido & 2 != 0 {
            t += "su disco admite varios controladores: aquí se usa solo este camino\n";
        }
        t += &format!("{} interrupciones, {} reinicios, {} terminaciones sin dueño", self.interrupciones, self.recuperaciones, self.sueltas);
        t
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    /// Un apagado ordenado, que es lo que garantiza que no pierda nada aunque se
    /// quede sin corriente.
    fn suspender(&mut self) -> Vec<String> {
        let mut hecho = Vec::new();
        if self.suspendido || self.ausente {
            return hecho;
        }
        if self.activo && self.id.cache && self.colas.len() > 1 {
            for nsid in self.espacios.iter().map(|e| e.nsid).collect::<Vec<u32>>() {
                match self.sincronica(1, Sqe::nueva(es::VACIAR, nsid), PLAZO_VACIAR_MS) {
                    Ok(_) => hecho.push(format!("espacio {}: caché llevada al medio", nsid)),
                    Err(f) => hecho.push(format!("espacio {}: no se pudo vaciar la caché: {}", nsid, f)),
                }
            }
        }
        match self.apagar() {
            Ok(()) => hecho.push(String::from("controlador apagado en orden")),
            Err(f) => hecho.push(format!("{}", f)),
        }
        self.suspendido = true;
        for h in &hecho {
            self.diario.anotar(format!("antes de dormir: {}", h));
        }
        hecho
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        if !self.suspendido {
            return Ok(Reanudacion { retomado: false, perdidas: 0, notas: Vec::new() });
        }
        self.suspendido = false;
        let vuelta = self.enlace.despertar().and_then(|_| self.encender());
        if let Err(f) = vuelta {
            if self.csts() == u32::MAX {
                self.irse("no volvió al despertar");
                return Err(Fallo::ausente("despertar el controlador"));
            }
            self.recuperar(&format!("no volvió al despertar: {}", f))?;
        }
        self.por_escanear = true;
        self.atender_tareas();
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: alloc::vec![String::from("el NVMe se volvió a encender y a configurar")] })
    }
}

impl Drop for Nvme {
    /// Apagado en orden y sin acceso a la memoria antes de soltarla.
    fn drop(&mut self) {
        if self.suspendido {
            return;
        }
        if let Err(f) = self.apagar() {
            self.diario.avisar(format!("al soltarlo: {}", f));
        }
    }
}

/// El primer sector malo de una orden, según el registro de errores.
pub(crate) fn sector_en_errores(b: &[u8], cola: u16, id: u16) -> Option<u64> {
    b.chunks_exact(64)
        .find(|e| crate::le64(e, 0) != 0 && crate::le16(e, 8) == cola && crate::le16(e, 10) == id)
        .map(|e| crate::le64(e, 16))
}

/// Los números de los espacios de una lista (CNS 2).
pub(crate) fn lista_espacios(b: &[u8]) -> Vec<u32> {
    (0..PAGINA / 4).map(|n| le32(b, n * 4)).take_while(|&n| n != 0).collect()
}
