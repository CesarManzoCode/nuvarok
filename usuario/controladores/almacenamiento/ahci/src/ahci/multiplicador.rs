//! Multiplicadores de puertos SATA: hasta 15 aparatos detrás de un puerto.
//!
//! Se habla con uno por vez («command-based switching»), que es como trabaja
//! este controlador: cada aparato es un `PuertoSata` con su lugar (`pmp`) y la
//! memoria de DMA del puerto compartida. El multiplicador contesta en el lugar
//! 15, y sus registros se leen y escriben con órdenes ATA propias.
//!
//! Tras un `COMRESET` solo se ve el aparato del lugar 0, así que hay que
//! preguntarle al puerto si es un multiplicador con un reinicio por orden
//! dirigido al 15. Se hace donde puede haber uno: puertos eSATA y tarjetas que
//! suelen llevarlos. A un disco solo, en un puerto interno, no se lo molesta.

use super::*;

const LUGAR_MULTIPLICADOR: u8 = 15;
/// READ y WRITE PORT MULTIPLIER.
const LEER: u8 = 0xE4;
const ESCRIBIR: u8 = 0xE8;

/// Registros generales: identidad y puertos.
const IDENTIDAD: u8 = 0;
const PUERTOS: u8 = 2;
/// Propio de los SiI3726 y SiI3826: el bit 0 confirma antes de tiempo, y con
/// varios discos a la vez se pierde alguna confirmación.
const SII_POLITICA: u8 = 129;
/// Registros de cada enlace, con la forma de `SSTS`, `SERR` y `SCTL`.
const ENLACE_ESTADO: u8 = 0;
const ENLACE_ERROR: u8 = 1;
const ENLACE_CONTROL: u8 = 2;

/// Lo que se supo de un multiplicador.
struct Multiplicador {
    identidad: u32,
    /// Lugares con un aparato, sin los de la caja.
    ocupados: Vec<u8>,
}

impl Multiplicador {
    /// Los que se pierden o se confunden con un reinicio por orden: se da por
    /// hecho que lo que hay detrás son discos.
    fn sin_reinicio(&self) -> bool {
        let (fabricante, aparato) = partes(self.identidad);
        fabricante == 0x1095 && matches!(aparato, 0x3726 | 0x3826 | 0x4723 | 0x4726)
            || fabricante == 0x197b && matches!(aparato, 0x0562 | 0x2352 | 0x0325)
    }
}

/// Fabricante y aparato: los 16 bits bajos y los altos.
fn partes(identidad: u32) -> (u16, u16) {
    (identidad as u16, (identidad >> 16) as u16)
}

/// El lugar que no es un disco sino el procesador de la caja.
fn lugar_de_la_caja(identidad: u32) -> Option<u8> {
    match partes(identidad) {
        (0x1095, 0x3726 | 0x3826) => Some(5),
        (0x1095, 0x4726) => Some(6),
        (0x11ab, 0x4140) => Some(4),
        (0x1b4b, 0x9705) => Some(5),
        _ => None,
    }
}

/// Si el puerto recién preparado lleva un multiplicador, pone en `puertos` lo que
/// hay detrás; si no, el puerto.
pub(super) fn abrir(mut p: PuertoSata, puertos: &mut Vec<PuertoSata>, notas: &mut Vec<String>) {
    let comp = p.comp.clone();
    let puede = comp.cap & cap::SPM != 0 && (comp.rarezas.buscar_pmp || p.rd(preg::CMD) & cmd::ESP != 0);
    if p.tipo != tipo_disco::MULTIPLICADOR && (!puede || p.caido) {
        puertos.push(p);
        return;
    }
    if p.motor.is_none()
        && let Err(f) = Controlador::dar_memoria_y_arrancar(&mut p)
    {
        p.anotar(format!("{}", f));
        puertos.push(p);
        return;
    }
    let firma = p.reinicio_por_orden(LUGAR_MULTIPLICADOR);
    if firma != Ok(FIRMA_MULTIPLICADOR) {
        if p.tipo == tipo_disco::MULTIPLICADOR {
            p.caido = true;
            p.fallo_completo(format!("el multiplicador no contestó al reinicio: {:x?}", firma));
        } else if let Err(e) = firma
            && let Err(f) = p.recuperar(&format!("buscando un multiplicador: {}", e))
        {
            p.anotar(format!("{}", f));
        }
        puertos.push(p);
        return;
    }
    p.tipo = tipo_disco::MULTIPLICADOR;
    let m = match p.levantar_multiplicador() {
        Ok(m) => m,
        Err(e) => {
            p.caido = true;
            p.fallo_completo(e);
            puertos.push(p);
            return;
        }
    };
    let (fabricante, aparato) = partes(m.identidad);
    notas.push(format!("puerto {}: multiplicador {:04x}:{:04x} con aparatos en {:?}", p.numero, fabricante, aparato, m.ocupados));
    for &lugar in &m.ocupados {
        let mut hijo = p.detras(lugar);
        if let Err(e) = hijo.reconocer(m.sin_reinicio()) {
            hijo.caido = true;
            hijo.fallo_completo(e);
        }
        if !hijo.id.as_ref().is_some_and(|i| rarezas::es_configuracion(&i.modelo)) {
            puertos.push(hijo);
        }
    }
}

/// Vuelve a levantar los multiplicadores después de reiniciar el controlador.
pub(super) fn reanudar(puertos: &mut [PuertoSata], notas: &mut Vec<String>, fallos: &mut Vec<String>) {
    let mut hechos: Vec<(u32, Result<(), String>)> = Vec::new();
    for p in puertos.iter_mut().filter(|p| p.pmp.is_some()) {
        let numero = p.numero;
        if !hechos.iter().any(|h| h.0 == numero) {
            let paso = p.reponer_puerto().and_then(|()| p.reiniciar_tras_multiplicador());
            hechos.push((numero, paso));
        }
        let puerto = hechos.iter().find(|h| h.0 == numero).map_or(Ok(()), |h| h.1.clone());
        let antes = p.id.as_ref().map(|i| (i.modelo.clone(), i.serie.clone(), i.sectores));
        let resultado = puerto.and_then(|()| p.reconocer(true)).and_then(|()| {
            let ahora = p.id.as_ref().map(|i| (i.modelo.clone(), i.serie.clone(), i.sectores));
            if antes == ahora { Ok(()) } else { Err(format!("el disco cambió mientras no se miraba: era {:?} y ahora es {:?}; no se usa", antes, ahora)) }
        });
        match resultado {
            Ok(()) => {
                p.caido = false;
                p.recuperaciones += 1;
                notas.push(format!("{}: vuelto a tomar con su multiplicador", p.nombre()));
            }
            Err(e) => {
                p.caido = true;
                p.fallo_completo(e.clone());
                fallos.push(format!("{}: {}", p.nombre(), e));
            }
        }
    }
}

impl PuertoSata {
    /// El aparato del `lugar` de este multiplicador, aún sin reconocer.
    fn detras(&self, lugar: u8) -> PuertoSata {
        PuertoSata {
            comp: self.comp.clone(),
            numero: self.numero,
            unidad: 0,
            tipo: tipo_disco::OTRO,
            motor: self.motor.clone(),
            id: None,
            crudo: Vec::new(),
            velocidad_enlace: self.velocidad_enlace,
            pmp: Some(lugar),
            atapi: None,
            rareza: rarezas::Modelo::default(),
            ahorro: Ahorro::ComoEstaba,
            ncq: false,
            profundidad: 1,
            caido: false,
            corte: None,
            sucio: false,
            comandos: 0,
            errores: 0,
            recuperaciones: 0,
            sectores_leidos: 0,
            sectores_escritos: 0,
            registro: Vec::new(),
        }
    }

    /// Averigua qué es, salvo que haya que darlo por disco, y lo identifica.
    fn reconocer(&mut self, es_disco: bool) -> Result<(), String> {
        if es_disco {
            if self.tipo == tipo_disco::OTRO {
                self.tipo = tipo_disco::ATA;
            }
        } else {
            self.tipo = match self.reinicio_por_orden(self.pmp.unwrap_or(0))? {
                FIRMA_ATA => tipo_disco::ATA,
                FIRMA_ATAPI => tipo_disco::ATAPI,
                otra => {
                    self.anotar(format!("firma {:#010x}: no es un disco ATA, solo se lista", otra));
                    return Ok(());
                }
            };
        }
        match self.tipo {
            tipo_disco::ATAPI => self.identificar_paquete(),
            tipo_disco::ATA => self.identificar(),
            _ => Ok(()),
        }
        .map_err(|f| format!("{}", f))
    }

    /// Escribe en la ranura 0 un FIS de control: solo cambia el bit de reinicio.
    fn poner_control(&self, lugar: u8, reiniciar: bool) -> Result<(), String> {
        /// En la cabecera: es un reinicio, y `BSY` se limpia al recibirlo.
        const REINICIO: u32 = 1 << 8 | 1 << 10;
        let m = self.motor().map_err(|f| f.que)?;
        let mut fis = [0u8; ata::LARGO_FIS];
        fis[0] = 0x27;
        fis[1] = lugar;
        fis[15] = if reiniciar { 1 << 2 } else { 0 };
        let dw0 = ata::LARGO_FIS as u32 / 4 | u32::from(lugar) << 12 | if reiniciar { REINICIO } else { 0 };
        let tabla_bus = m.bus + OFS_TABLAS as u64;
        // SEGURIDAD: la tabla y la cabecera de la ranura 0 están en el mapeo
        // propio, alineadas a 4, y no hay órdenes en curso.
        unsafe {
            ptr::copy_nonoverlapping(fis.as_ptr(), (m.mapa.direccion + OFS_TABLAS) as *mut u8, fis.len());
            let cabecera = (m.mapa.direccion + OFS_LISTA) as *mut u32;
            for (k, v) in [dw0, 0, tabla_bus as u32, (tabla_bus >> 32) as u32].into_iter().enumerate() {
                ptr::write_volatile(cabecera.add(k), v);
            }
        }
        fence(Ordering::SeqCst);
        self.wr(preg::CI, 1);
        if esperar_hasta(Duracion::desde_ms(500), Duracion::desde_ms(1), || self.rd(preg::CI) & 1 == 0) {
            return Ok(());
        }
        Err(format!("no salió el FIS de control: {}", self.detalle_registros()))
    }

    /// Reinicio por orden (`SRST`) de lo que hay en `lugar`; devuelve su firma.
    pub(super) fn reinicio_por_orden(&mut self, lugar: u8) -> Result<u32, String> {
        if !self.detener(false) {
            return Err(format!("el puerto no se detuvo: {}", self.detalle_registros()));
        }
        if self.comp.sclo && self.rd(preg::TFD) & (TFD_BSY | TFD_DRQ) != 0 {
            self.comp.mmio.modificar(self.base() + preg::CMD, 0, cmd::CLO);
            esperar_hasta(Duracion::desde_ms(500), Duracion::desde_ms(1), || self.rd(preg::CMD) & cmd::CLO == 0);
        }
        self.limpiar_estados();
        self.arrancar();
        self.poner_control(lugar, true)?;
        pausa(Duracion::desde_ms(1));
        self.poner_control(lugar, false)?;
        // El aparato tiene 2 ms para levantar BSY; antes, leer «libre» no dice nada.
        pausa(Duracion::desde_ms(150));
        if !esperar_hasta(Duracion::desde_s(10), Duracion::desde_ms(5), || self.rd(preg::TFD) & (TFD_BSY | TFD_DRQ) == 0) {
            return Err(format!("sigue ocupado tras el reinicio por orden: {}", self.detalle_registros()));
        }
        Ok(self.rd(preg::SIG))
    }

    /// Una orden al propio multiplicador; devuelve los registros que contesta.
    fn orden_multiplicador(&mut self, orden: u8, registro: u8, enlace: u8, valor: u32) -> Result<[u8; 20], String> {
        let mut fis = ata::fis_sin_datos(orden);
        let [b0, b1, b2, b3] = valor.to_le_bytes();
        fis[3] = registro;
        (fis[4], fis[5], fis[6], fis[12]) = (b1, b2, b3, b0);
        fis[7] = enlace;
        let suyo = self.pmp.replace(LUGAR_MULTIPLICADOR);
        let o = Orden { fis, escribir: false, prd: Vec::new(), lba: 0, sectores: 0, cdb: None };
        let fin = self.correr(core::slice::from_ref(&o), false, Duracion::desde_s(3));
        self.pmp = suyo;
        fin.map(|()| self.fis_d2h()).map_err(|e| format!("registro {} del enlace {} del multiplicador: {}", registro, enlace, e))
    }

    fn leer_multiplicador(&mut self, registro: u8, enlace: u8) -> Result<u32, String> {
        let f = self.orden_multiplicador(LEER, registro, enlace, 0)?;
        Ok(u32::from_le_bytes([f[12], f[4], f[5], f[6]]))
    }

    fn escribir_multiplicador(&mut self, registro: u8, enlace: u8, valor: u32) -> Result<(), String> {
        self.orden_multiplicador(ESCRIBIR, registro, enlace, valor).map(|_| ())
    }

    /// Con el multiplicador ya reiniciado: levanta sus enlaces y dice en cuáles
    /// hay algo.
    fn levantar_multiplicador(&mut self) -> Result<Multiplicador, String> {
        self.detener(false);
        self.comp.mmio.modificar(self.base() + preg::CMD, 0, cmd::PMA);
        self.limpiar_estados();
        self.arrancar();
        let identidad = self.leer_multiplicador(IDENTIDAD, LUGAR_MULTIPLICADOR)?;
        let cuantos = (self.leer_multiplicador(PUERTOS, LUGAR_MULTIPLICADOR)? & 0xF) as u8;
        if matches!(partes(identidad), (0x1095, 0x3726 | 0x3826)) {
            let v = self.leer_multiplicador(SII_POLITICA, LUGAR_MULTIPLICADOR)?;
            self.escribir_multiplicador(SII_POLITICA, LUGAR_MULTIPLICADOR, v & !1)?;
        }
        let caja = lugar_de_la_caja(identidad);
        let lugares = || (0..cuantos).filter(move |&n| Some(n) != caja);
        for n in lugares() {
            self.escribir_multiplicador(ENLACE_CONTROL, n, 1 | SCTL_SIN_AHORRO)?;
        }
        pausa(Duracion::desde_ms(2));
        for n in lugares() {
            self.escribir_multiplicador(ENLACE_CONTROL, n, SCTL_SIN_AHORRO)?;
        }
        let inicio = Instante::ahora();
        let mut ocupados = Vec::new();
        for n in lugares() {
            loop {
                let det = self.leer_multiplicador(ENLACE_ESTADO, n)? & 0xF;
                if det == 3 {
                    self.escribir_multiplicador(ENLACE_ERROR, n, u32::MAX)?;
                    ocupados.push(n);
                    break;
                }
                let t = inicio.transcurrido();
                if (det == 0 && t >= Duracion::desde_ms(400)) || t >= Duracion::desde_ms(2000) {
                    break;
                }
                pausa(Duracion::desde_ms(10));
            }
        }
        Ok(Multiplicador { identidad, ocupados })
    }

    /// Reinicia el enlace del puerto y, detrás, el multiplicador y todos los
    /// suyos. `Ok` si este aparato sigue ahí.
    pub(super) fn reiniciar_tras_multiplicador(&mut self) -> Result<(), String> {
        self.wr(preg::SCTL, 1 | SCTL_SIN_AHORRO);
        pausa(Duracion::desde_ms(2));
        self.wr(preg::SCTL, SCTL_SIN_AHORRO);
        if !esperar_hasta(Duracion::desde_s(1), Duracion::desde_ms(5), || self.rd(preg::SSTS) & 0xF == 3) {
            return Err(format!("sin enlace con el multiplicador: SSTS={:#010x}", self.rd(preg::SSTS)));
        }
        let firma = self.reinicio_por_orden(LUGAR_MULTIPLICADOR)?;
        if firma != FIRMA_MULTIPLICADOR {
            return Err(format!("ya no hay un multiplicador en el puerto (firma {:#010x})", firma));
        }
        let m = self.levantar_multiplicador()?;
        let lugar = self.pmp.unwrap_or(LUGAR_MULTIPLICADOR);
        if lugar != LUGAR_MULTIPLICADOR && !m.ocupados.contains(&lugar) {
            return Err(format!("el aparato del lugar {} ya no está", lugar));
        }
        Ok(())
    }

    /// Le vuelve a dar al puerto su lista de comandos y sus FIS recibidos.
    fn reponer_puerto(&mut self) -> Result<(), String> {
        let (lista, fis) = self.direcciones_programadas().ok_or_else(|| String::from("sin memoria de DMA"))?;
        self.detener(true);
        self.comp.bus_maestro.store(false, Ordering::SeqCst);
        self.comp.encender_bus_maestro().map_err(|f| format!("{}", f))?;
        self.wr(preg::CLB, lista as u32);
        self.wr(preg::CLBU, (lista >> 32) as u32);
        self.wr(preg::FB, fis as u32);
        self.wr(preg::FBU, (fis >> 32) as u32);
        self.limpiar_estados();
        self.wr(preg::IE, is::ACTIVOS);
        Ok(())
    }
}
