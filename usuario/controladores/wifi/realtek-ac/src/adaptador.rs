//! El controlador visto por el servicio `wifi`: cómo se toma el aparato, lo que
//! el chip sabe hacer y cada pedido de la familia.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::espera;
use controlador::fallo::{Causa, Fallo};
use controlador::familias::Comun;
use controlador::familias::wifi::*;
use controlador::modulo::AparatoModulo;
use controlador::Contexto;
use realtek_wifi::{Cola, Regs, Via};

use crate::bluetooth::{self, Bluetooth};
use crate::busqueda::{self, EnCurso};
use crate::canal::Sintonia;
use crate::chip::{self, Chip, Parametros};
use crate::claves::{self, Claves};
use crate::efuse::{self, Efuse};
use crate::equipo::{Equipo, Memoria};
use crate::haces::{self, Formador};
use crate::ordenes::{self, Mensaje, Ordenes};
use crate::phy::Radio;
use crate::potencia::norma_de;
use crate::dinamico::{self, Dinamico};
use crate::seguimiento::Seguimiento;
use crate::tramas::{self, Destino, Perfil};
use crate::transporte::{AVISO_IRQ, AVISO_USB_RX, AVISO_USB_TX, Transporte};
use crate::{coex, descriptor, encendido, firmware, iqk8723, iqk88xxa, mac, r8723x, r8814a, r8821c, r8822b, r8822c, r88xxa, reg, reservadas, tx8822c};

/// Identificadores que el chip distingue; el 0 es el de la interfaz.
const MACIDS: u8 = 32;

/// Segundos sin canal puesto antes de apagar el chip.
const ESPERA_DE_REPOSO: u8 = 3;
/// Segundos que se le dan al firmware para terminar de buscar.
const PACIENCIA_DE_BUSQUEDA: u8 = 25;

struct Puesta {
    estacion: Estacion,
    estado: EstadoEstacion,
    macid: u8,
    perfil: Perfil,
    medidas: MedidasEstacion,
    /// La tasa de envío que dijo el firmware, como la numera el chip.
    codigo_tx: Option<u8>,
    nivel_senal: u8,
}

pub struct Modulo {
    e: Equipo,
    radio: Radio,
    micro: Vec<u8>,
    arranque: Vec<String>,
    encendido: bool,
    suspendido: bool,
    ausente: bool,
    /// Encendida para el servicio pero con el chip apagado, por no haber canal
    /// puesto.
    en_reposo: bool,
    /// Vueltas seguidas sin nada que oír.
    ociosa: u8,
    /// El interruptor de radio del equipo la tiene cortada.
    tapada: bool,

    contextos: Vec<(u8, Canal)>,
    activo: Option<u8>,
    sintonia: Sintonia,
    mhz: u16,
    calibrar_pendiente: bool,
    recorriendo: bool,
    /// La búsqueda que hace el firmware.
    busqueda: Option<EnCurso>,
    /// El fin de una búsqueda por avisar: (interfaz, cancelada).
    fin_de_busqueda: Option<(u8, bool)>,
    seguimiento: Seguimiento,
    dinamico: Dinamico,
    /// El punto al que se le contestan los sondeos para formar haces.
    formador: Option<Formador>,
    bt: Bluetooth,
    /// El Bluetooth contó algo y falta decidir de nuevo.
    bt_cambio: bool,
    /// Balizas del punto oídas en la ventana de dos segundos en curso, segundos
    /// que lleva y si la anterior se quedó corta.
    balizas: u16,
    segundos_de_balizas: u8,
    sin_balizas: bool,
    pais: [u8; 2],

    interfaz: Option<Interfaz>,
    enlace: Enlace,
    estaciones: Vec<Puesta>,
    claves: Claves,
    umbral_rts: Option<u16>,
    filtro: Filtro,
    filtro_base: u32,
    mapa_control: u16,

    baliza: Option<Baliza>,
    pendientes: Vec<u16>,

    ahorro: Ahorro,
    dormido: bool,
    trafico: u32,

    /// (número del informe, marca, estación).
    informes: Vec<(u16, u32, Option<u16>)>,
    cuenta_informes: u16,
    /// Envíos cuyo informe no llegó, por contar en el siguiente aviso.
    sin_respuesta: Vec<Enviada>,
    cuentas: Contadores,
}

fn sin_interfaz() -> Fallo {
    Fallo::nuevo(Causa::Argumento, "esa interfaz no está puesta")
}

/// Toma el aparato: elige la vía, enciende una vez para leer la memoria de
/// fábrica y lo deja apagado.
pub fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorWifi>, Fallo> {
    let Contexto { aparato, dato, avisos, firmware: archivos, mut diario, .. } = contexto;
    let chip = chip::de_dato(dato).ok_or_else(|| Fallo::nuevo(Causa::Argumento, "regla sin chip"))?;
    let par: &'static Parametros = chip.parametros();
    let micro = archivos.leer(par.firmware)?;
    let bus: Box<dyn Transporte> = match aparato {
        AparatoModulo::Pci(a) => {
            a.bus_maestro(true).map_err(|e| Fallo::sistema("permitir que el aparato lea memoria", e))?;
            Box::new(crate::via_pcie::Pcie::nuevo(a, &avisos, par.cpu == chip::Cpu::R3081)?)
        }
        AparatoModulo::Usb(a) => {
            let mut usb = realtek_wifi::usb::Usb::nuevo(a, avisos.duplicar()?, AVISO_USB_RX, AVISO_USB_TX)?;
            usb.repetir_seccion = matches!(chip, Chip::R8822b | Chip::R8822c | Chip::R8821c);
            let i = match usb.salidas.len() {
                2 => 2,
                3 => 3,
                4 => 4,
                n => return Err(Fallo::nuevo(Causa::NoSoportado, format!("un aparato USB con {} puntos bulk de salida", n))),
            };
            Box::new(crate::via_usb::ViaUsb::nuevo(usb, &par.reparto[i]))
        }
        AparatoModulo::Sdio(a) => {
            let sdio = realtek_wifi::sdio::Sdio::nuevo(a, &avisos, AVISO_IRQ)?;
            Box::new(crate::via_sdio::ViaSdio::nuevo(sdio, par.cpu == chip::Cpu::R3081, par.pagina))
        }
        otro => return Err(Fallo::nuevo(Causa::Argumento, format!("{} no llega por el bus {}", par.nombre, otro.bus()))),
    };
    let mut regs = Regs::nuevo(bus);
    // Versión del silicio y cuántas cadenas de radio trae.
    let version = regs.l32(0x00f0);
    regs.comprobar("leer la versión del chip")?;
    if version == u32::MAX {
        return Err(Fallo::nuevo(Causa::Ausente, "el chip no responde"));
    }
    let mut e = Equipo {
        regs,
        par,
        corte: ((version >> 12) & 0x0f) as u8,
        // El 8814A no lo dice aquí: siempre tiene al menos dos.
        dos_cadenas: chip == Chip::R8814a || version & (1 << 27) != 0,
        memoria: Memoria::default(),
        ordenes: Ordenes::default(),
        diario: Vec::new(),
    };
    let fabrica = leer_fabrica(&mut e, &micro);
    let apagado = encendido::apagar(&mut e);
    let ef = fabrica?;
    apagado?;
    let pais = ef.pais.unwrap_or(*b"00");
    let radio = Radio::nueva(&e, ef)?;
    diario.anotar(format!(
        "{} corte {}, placa {:#04x}, {} flujo(s), firmware {}",
        par.nombre,
        e.corte,
        radio.efuse.rfe,
        radio.flujos,
        firmware::version(&micro)
    ));
    if radio.efuse.mac_inventada {
        diario.avisar("la memoria de fábrica no trae una dirección MAC: se usa una al azar");
    }
    let arranque = diario.lineas().to_vec();
    Ok(Box::new(Modulo {
        e,
        radio,
        micro,
        arranque,
        encendido: false,
        suspendido: false,
        ausente: false,
        en_reposo: false,
        ociosa: 0,
        tapada: false,
        contextos: Vec::new(),
        activo: None,
        sintonia: Sintonia { g5: false, central: 1, primario: 1, ancho: 0, sub: 0 },
        mhz: 2412,
        calibrar_pendiente: false,
        recorriendo: false,
        busqueda: None,
        fin_de_busqueda: None,
        seguimiento: Seguimiento::default(),
        dinamico: Dinamico::default(),
        formador: None,
        bt: Bluetooth::default(),
        bt_cambio: false,
        balizas: 0,
        segundos_de_balizas: 0,
        sin_balizas: false,
        pais,
        interfaz: None,
        enlace: Enlace::default(),
        estaciones: Vec::new(),
        claves: Claves::default(),
        umbral_rts: None,
        filtro: Filtro::default(),
        filtro_base: 0,
        mapa_control: 0,
        baliza: None,
        pendientes: Vec::new(),
        ahorro: Ahorro::default(),
        dormido: false,
        trafico: 0,
        informes: Vec::new(),
        cuenta_informes: 0,
        sin_respuesta: Vec::new(),
        cuentas: Contadores::default(),
    }))
}

/// El firmware de 3081 es quien informa de lo que sabe el chip: se carga para
/// leer la memoria de fábrica.
fn leer_fabrica(e: &mut Equipo, micro: &[u8]) -> Result<Efuse, Fallo> {
    e.regs.bus.preparar()?;
    encendido::encender(e)?;
    // Los 88xxA no informan de nada: su memoria se lee sin firmware.
    if !r88xxa::es(e.chip()) {
        e.regs.e8(reg::C2HEVT, efuse::C2H_PEDIR_INFORME);
        firmware::cargar(e, micro)?;
    }
    efuse::leer(e)
}

impl Modulo {
    fn exigir_encendido(&self) -> Result<(), Fallo> {
        if self.suspendido {
            return Err(Fallo::nuevo(Causa::Suspendido, "el chip está suspendido"));
        }
        if !self.encendido {
            return Err(Fallo::nuevo(Causa::Argumento, "la radio está apagada"));
        }
        Ok(())
    }

    fn anotar_fallo(&mut self, que: &str, r: Result<(), Fallo>) {
        if let Err(f) = r {
            self.e.anotar(format!("{}: {}", que, f.texto));
        }
    }

    /// De cero a la radio escuchando.
    fn arrancar(&mut self) -> Result<(), Fallo> {
        let e = &mut self.e;
        e.regs.bus.preparar()?;
        encendido::encender(e)?;
        if r88xxa::es(e.chip()) {
            r88xxa::antes_del_firmware(e)?;
            firmware::cargar(e, &self.micro)?;
            r88xxa::iniciar_mac(e, &self.radio)?;
        } else {
            firmware::cargar(e, &self.micro)?;
            mac::iniciar(e)?;
        }
        match e.chip() {
            Chip::R8822b => r8822b::preparar(e, &mut self.radio)?,
            Chip::R8821c => r8821c::preparar(e, &mut self.radio)?,
            Chip::R8822c => r8822c::preparar(e, &mut self.radio)?,
            Chip::R8723d | Chip::R8703b => r8723x::preparar(e, &mut self.radio)?,
            Chip::R8812a | Chip::R8821a => r88xxa::preparar(e, &mut self.radio)?,
            Chip::R8814a => r8814a::preparar(e, &mut self.radio)?,
        }
        mac::despues(e)?;
        e.regs.bus.arrancar()?;
        ordenes::presentar(e, self.radio.efuse.rfe, self.radio.flujos)?;
        coex::iniciar(e, &self.radio.efuse)?;
        self.bt = Bluetooth::nuevo(e, &self.radio.efuse)?;
        self.bt_cambio = false;
        mac::motor_de_cifrado(e)?;
        self.filtro_base = e.regs.l32(reg::RCR);
        self.mapa_control = e.regs.l16(reg::RXFLTMAP1);
        self.seguimiento = Seguimiento::nuevo(e, &self.radio);
        self.dinamico = Dinamico::nuevo(e);
        self.formador = None;
        // El chip arranca en 2,4 GHz: la próxima sintonía tiene que ver el
        // cambio de banda.
        self.sintonia.g5 = false;
        // Lo que la predistorsión dejó en el chip se perdió al apagarlo.
        self.radio.correcciones = Default::default();
        self.claves = Claves::default();
        self.dormido = false;
        self.en_reposo = false;
        self.ociosa = 0;
        let todas = (1u8 << self.radio.flujos) - 1;
        if (self.radio.antena_tx, self.radio.antena_rx) != (todas, todas) {
            self.poner_antenas()?;
        }
        self.e.regs.comprobar("encender la radio")
    }

    fn poner_antenas(&mut self) -> Result<(), Fallo> {
        match self.e.chip() {
            Chip::R8822b => r8822b::antenas(&mut self.e, &self.radio)?,
            Chip::R8822c => r8822c::antenas(&mut self.e, &self.radio),
            _ => {}
        }
        self.e.regs.comprobar("elegir las antenas")
    }

    /// Antena y alimentación del chip, hasta dejarlo apagado.
    fn apagar_chip(&mut self) -> Result<(), Fallo> {
        self.e.regs.bus.parar();
        let c = coex::apagar(&mut self.e, &self.radio.efuse);
        self.anotar_fallo("devolver la antena", c);
        encendido::apagar(&mut self.e)
    }

    /// Sin canal puesto no hay nada que oír ni a quién hablar.
    fn puede_reposar(&self) -> bool {
        self.contextos.is_empty()
            && self.estaciones.is_empty()
            && self.baliza.is_none()
            && !self.recorriendo
            && self.interfaz.is_none_or(|i| i.modo == Modo::Estacion)
    }

    /// Apaga el chip mientras no hay conexión; `despertar` lo devuelve como
    /// estaba. Las claves que quedaran eran de una conexión que ya no está.
    fn reposar(&mut self) -> Result<(), Fallo> {
        self.salir_del_ahorro()?;
        // Si el apagado falla a medias, el arranque completo de `despertar`
        // vuelve a empezar de cero.
        self.en_reposo = true;
        self.informes.clear();
        self.claves = Claves::default();
        self.apagar_chip()
    }

    /// Se llama antes de todo lo que toque el chip.
    fn despertar(&mut self) -> Result<(), Fallo> {
        self.ociosa = 0;
        if !self.en_reposo {
            return Ok(());
        }
        if let Err(f) = self.arrancar() {
            let _ = self.apagar_chip();
            return Err(Fallo::nuevo(f.causa, format!("volver a encender la radio: {}", f.texto)));
        }
        if let Some(i) = self.interfaz {
            self.escribir_interfaz(&i)?;
            if self.enlace.bssid != [0; 6] && i.modo == Modo::Estacion {
                self.escribir_direccion(reg::BSSID, self.enlace.bssid);
            }
        }
        if self.recorriendo {
            self.dinamico.recorrido(&mut self.e, self.radio.caminos, true);
        }
        self.e.regs.comprobar("volver a encender la radio")
    }

    fn escribir_interfaz(&mut self, interfaz: &Interfaz) -> Result<(), Fallo> {
        self.escribir_direccion(reg::MAC_ADDR, interfaz.mac);
        let punto = interfaz.modo == Modo::PuntoAcceso;
        self.tipo_de_red(if punto { 3 } else { 0 });
        // La función de baliza en marcha; como punto, sin ajustar el reloj por
        // las balizas ajenas.
        let control = match interfaz.modo {
            Modo::PuntoAcceso => reg::EN_BCN_FUNCTION | reg::DIS_TSF_UDT,
            _ => reg::EN_BCN_FUNCTION,
        };
        self.e.regs.e8(reg::BCN_CTRL, control);
        if punto {
            self.escribir_direccion(reg::BSSID, interfaz.mac);
        }
        self.aplicar_filtro()
    }

    fn detener(&mut self) -> Result<(), Fallo> {
        let r = if self.en_reposo { Ok(()) } else { self.apagar_chip() };
        self.en_reposo = false;
        self.encendido = false;
        self.interfaz = None;
        self.enlace = Enlace::default();
        self.estaciones.clear();
        self.contextos.clear();
        self.activo = None;
        self.baliza = None;
        self.pendientes.clear();
        self.informes.clear();
        self.dormido = false;
        self.formador = None;
        if let Some(b) = self.busqueda.take() {
            self.fin_de_busqueda = Some((b.interfaz, true));
            self.recorriendo = false;
        }
        r
    }

    fn poner_potencias(&mut self) -> Result<(), Fallo> {
        let (r1, r2) = norma_de(self.pais);
        let em = self.sintonia.emision(if self.sintonia.g5 { r2 } else { r1 });
        let r = &self.radio;
        let deriva = &self.seguimiento;
        let de = |cadena: usize| {
            let mut v = r.potencias.de_cadena(&r.efuse.potencias[cadena], &em, cadena);
            deriva.ajustar(&mut v, cadena);
            v
        };
        let (a, b) = (de(0), de(1));
        match self.e.chip() {
            Chip::R8822c => r8822c::poner_potencias(&mut self.e, &[&a, &b], r.caminos),
            Chip::R8822b => {
                r8822b::poner_potencias(&mut self.e, 0, &a);
                if r.caminos > 1 {
                    r8822b::poner_potencias(&mut self.e, 1, &b);
                }
            }
            Chip::R8821c => r8821c::poner_potencias(&mut self.e, 0, &a),
            Chip::R8723d | Chip::R8703b => r8723x::poner_potencias(&mut self.e, &a),
            Chip::R8812a | Chip::R8821a => r88xxa::poner_potencias(&mut self.e, r, [&a, &b], self.sintonia.g5)?,
            Chip::R8814a => {
                let (c, d) = (de(2), de(3));
                r8814a::poner_potencias(&mut self.e, [&a, &b, &c, &d], self.sintonia.g5);
            }
        }
        self.e.regs.comprobar("poner las potencias")
    }

    fn sintonizar(&mut self, canal: &Canal) -> Result<(), Fallo> {
        let s = Sintonia::de(canal, self.e.par.bandas_5)?;
        // Un canal nuevo corta la búsqueda que hubiera.
        self.abandonar_busqueda();
        self.salir_del_ahorro()?;
        let cambio_de_banda = s.g5 != self.sintonia.g5;
        match self.e.chip() {
            Chip::R8822b => r8822b::sintonizar(&mut self.e, &self.radio, &s)?,
            Chip::R8821c => r8821c::sintonizar(&mut self.e, &self.radio, &s, self.pais == *b"CN")?,
            Chip::R8822c => r8822c::sintonizar(&mut self.e, &self.radio, &s)?,
            Chip::R8723d | Chip::R8703b => r8723x::sintonizar(&mut self.e, &s)?,
            Chip::R8812a | Chip::R8821a => r88xxa::sintonizar(&mut self.e, &self.radio, &s)?,
            Chip::R8814a => r8814a::sintonizar(&mut self.e, &mut self.radio, &s)?,
        }
        self.sintonia = s;
        self.mhz = canal.primario;
        if cambio_de_banda {
            coex::banda(&mut self.e, &self.radio.efuse, s.g5)?;
        }
        if self.e.chip() == Chip::R8821c {
            // Al sintonizar se vuelve a poner la escala de fábrica.
            self.seguimiento = Seguimiento::nuevo(&mut self.e, &self.radio);
        }
        self.seguimiento.olvidar();
        self.dinamico.reponer(&mut self.e, self.radio.caminos);
        self.calibrar_pendiente = true;
        self.repartir_con_bt();
        self.poner_potencias()
    }

    fn abandonar_busqueda(&mut self) {
        let Some(con_casa) = self.busqueda.as_ref().map(|b| b.casa.is_some()) else {
            return;
        };
        let r = busqueda::parar(&mut self.e, con_casa);
        self.anotar_fallo("dejar de buscar", r);
        self.terminar_busqueda(true);
    }

    /// Devuelve la radio, el filtro y la dirección a como estaban.
    fn terminar_busqueda(&mut self, cancelada: bool) {
        let Some(b) = self.busqueda.take() else { return };
        self.fin_de_busqueda = Some((b.interfaz, cancelada));
        let r = self.aplicar_filtro();
        self.anotar_fallo("volver a filtrar", r);
        if let Some(i) = self.interfaz {
            self.escribir_direccion(reg::MAC_ADDR, i.mac);
        }
        if busqueda::avisa_al_firmware(&self.e, &self.micro) {
            let r = ordenes::aviso_de_busqueda(&mut self.e, false);
            self.anotar_fallo("avisar del fin de la búsqueda", r);
        }
        self.recorriendo(b.interfaz, false);
        self.mhz = b.casa.map_or(b.mhz_antes, |c| c.1);
        if b.g5 != self.sintonia.g5 {
            let r = coex::banda(&mut self.e, &self.radio.efuse, self.sintonia.g5);
            self.anotar_fallo("volver a la banda", r);
        }
        let puesto = self.activo.and_then(|id| self.contextos.iter().find(|c| c.0 == id)).map(|c| c.1);
        let r = match (b.casa, puesto) {
            // Con conexión el firmware ya volvió a su canal.
            (Some(_), _) => self.poner_potencias(),
            (None, Some(canal)) => self.sintonizar(&canal),
            (None, None) => Ok(()),
        };
        self.anotar_fallo("volver de buscar", r);
    }

    /// Pone o quita la formación de haces según el punto al que se está
    /// conectado.
    fn revisar_haces(&mut self) {
        let estacion = self.interfaz.is_some_and(|i| i.modo == Modo::Estacion);
        let punto = self.estaciones.iter().find(|p| p.estacion.mac == self.enlace.bssid);
        let debido = punto.filter(|_| estacion && self.enlace.asociado).and_then(|p| {
            let vht = p.estacion.enlaces.first()?.vht?;
            haces::formador(self.e.chip(), &vht, self.enlace.bssid, self.enlace.aid)
        });
        if debido == self.formador {
            return;
        }
        if let Some(f) = self.formador.take() {
            haces::quitar(&mut self.e, &f);
        }
        if let Some(f) = debido {
            haces::poner(&mut self.e, &f, self.radio.antena_rx.count_ones() as u8);
            self.formador = debido;
        }
        // El sondeo de varios pide además sus tramas de control.
        let r = self.aplicar_filtro();
        self.anotar_fallo("preparar la formación de haces", r);
    }

    fn avisar_fin_de_busqueda(&mut self, n: &mut Novedades) {
        if let Some((interfaz, cancelada)) = self.fin_de_busqueda.take() {
            // Lo que se retuvo por estar fuera del canal ya puede salir.
            n.hay_lugar = 0x0f;
            n.eventos.push(Evento::FinBusqueda { interfaz, cancelada });
        }
    }

    fn cambio_de_canal(&mut self, canal: u8, llego: bool, n: &mut Novedades) {
        let Some(b) = &mut self.busqueda else { return };
        let g5 = canal > 14;
        let en_casa = b.casa.filter(|c| c.0.central == canal).map(|c| c.1);
        if llego {
            b.fuera = b.casa.is_some() && en_casa.is_none();
            if let Some(mhz) = en_casa.or_else(|| mhz_de(if g5 { Banda::G5 } else { Banda::G2 }, canal)) {
                self.mhz = mhz;
            }
            if en_casa.is_some() {
                n.hay_lugar = 0x0f;
            }
            return;
        }
        if en_casa.is_none() {
            b.fuera = b.casa.is_some();
        }
        if b.g5 != g5 {
            b.g5 = g5;
            let r = coex::banda(&mut self.e, &self.radio.efuse, g5);
            self.anotar_fallo("cambiar de banda al buscar", r);
        }
    }

    /// Lo que el reparto con el Bluetooth necesita saber del wifi.
    fn wifi_para_bt(&self) -> bluetooth::Wifi {
        let modo = self.interfaz.map(|i| i.modo);
        let estacion = modo == Some(Modo::Estacion);
        bluetooth::Wifi {
            conectado: (estacion && self.enlace.asociado) || (modo == Some(Modo::PuntoAcceso) && !self.estaciones.is_empty()),
            conectando: estacion && !self.enlace.asociado && !self.contextos.is_empty() && !self.recorriendo,
            buscando: self.recorriendo,
            g5: self.sintonia.g5,
            canal: self.sintonia.central,
            ancho: self.sintonia.ancho,
            en_ahorro: self.dormido,
            intervalo_baliza: self.enlace.intervalo,
            senal: self
                .estaciones
                .iter()
                .filter(|p| p.medidas.senal != 0)
                .map(|p| (i16::from(p.medidas.senal) + 100).clamp(0, 100) as u8)
                .min(),
        }
    }

    fn repartir_con_bt(&mut self) {
        if self.en_reposo || !self.bt.activo() {
            return;
        }
        let w = self.wifi_para_bt();
        let r = self.bt.correr(&mut self.e, &w);
        self.anotar_fallo("repartir la antena con el Bluetooth", r);
    }

    /// Lo que se hace una vez por segundo con un canal puesto: compensar la
    /// temperatura y ajustar la recepción y las tasas a lo que se oye.
    /// Cada dos segundos, si llegaron menos de la mitad de las balizas del
    /// punto. Fuera del canal no se cuenta.
    fn contar_balizas(&mut self) {
        if !self.enlace.asociado || self.recorriendo || self.enlace.intervalo == 0 {
            (self.balizas, self.segundos_de_balizas, self.sin_balizas) = (0, 0, false);
            return;
        }
        self.segundos_de_balizas += 1;
        if self.segundos_de_balizas >= 2 {
            // Dos segundos son 1953 unidades de 1024 µs.
            let esperadas = 1953u16.div_ceil(self.enlace.intervalo);
            self.sin_balizas = self.balizas < esperadas / 2;
            (self.balizas, self.segundos_de_balizas) = (0, 0);
        }
    }

    fn ajustar_al_entorno(&mut self) {
        let (r1, r2) = norma_de(self.pais);
        let norma = if self.sintonia.g5 { r2 } else { r1 };
        let em = self.sintonia.emision(norma);
        match self.seguimiento.vuelta(&mut self.e, &self.radio, &em) {
            Ok(cambio) => {
                if cambio.potencias {
                    let r = self.poner_potencias();
                    self.anotar_fallo("poner las potencias compensadas", r);
                }
                if cambio.recalibrar {
                    self.calibrar_pendiente = true;
                    self.calibrar();
                }
            }
            Err(f) => self.e.anotar(f.texto),
        }
        if self.e.chip() == Chip::R8822c {
            let r = tx8822c::seguir(&mut self.e, &mut self.radio.correcciones);
            self.anotar_fallo("ajustar la predistorsión", r);
        }
        let de_0_a_100 = |dbm: i8| (dbm != 0).then(|| (i16::from(dbm) + 100).clamp(0, 100) as u8);
        let oido = dinamico::Enlace {
            senal_min: self.estaciones.iter().filter_map(|p| de_0_a_100(p.medidas.senal)).min(),
            tasa_min: self.estaciones.iter().filter_map(|p| p.codigo_tx).min(),
            g5: self.sintonia.g5,
            norma,
            dos_cadenas: self.radio.antena_tx == 3 && self.radio.antena_rx == 3,
            unica: self.enlace.asociado && self.estaciones.len() == 1 && self.interfaz.is_some_and(|i| i.modo == Modo::Estacion),
            cristal_de_fabrica: self.radio.efuse.cristal,
            bluetooth: self.bt.presente(),
            sin_balizas: self.sin_balizas,
        };
        let r = self.dinamico.vuelta(&mut self.e, self.radio.caminos, &oido);
        self.anotar_fallo("ajustar la recepción", r);
        if self.formador.is_some() {
            haces::ritmo(&mut self.e, oido.senal_min.is_some_and(|s| s >= 40));
        }
        for i in 0..self.estaciones.len() {
            let Some(p) = self.estaciones.get_mut(i) else { continue };
            let Some(senal) = de_0_a_100(p.medidas.senal) else { continue };
            if p.estado < EstadoEstacion::Asociada {
                continue;
            }
            let (macid, antes) = (p.macid, p.nivel_senal);
            p.nivel_senal = dinamico::nivel_de_senal(antes, senal);
            let cambio = p.nivel_senal != antes;
            let r = ordenes::informar_senal(&mut self.e, macid, senal);
            self.anotar_fallo("informar la señal", r);
            if cambio {
                let r = self.poner_estado_de(i, false);
                self.anotar_fallo("ajustar las tasas", r);
            }
        }
    }

    /// Antes de hablar de verdad por un canal nuevo. Si falla, se sigue con
    /// lo que haya y queda dicho.
    fn calibrar(&mut self) {
        if !self.calibrar_pendiente || self.recorriendo {
            return;
        }
        self.calibrar_pendiente = false;
        let asociado = self.enlace.asociado;
        let r = match self.e.chip() {
            Chip::R8822b => r8822b::calibrar(&mut self.e, asociado),
            Chip::R8821c => r8821c::calibrar(&mut self.e, asociado),
            Chip::R8822c => r8822c::calibrar(&mut self.e, &mut self.radio.correcciones, self.radio.efuse.tipo_seguimiento),
            Chip::R8814a => r8814a::calibrar(&mut self.e, &self.sintonia),
            Chip::R8723d | Chip::R8703b => iqk8723::calibrar(&mut self.e).map(|m| self.radio.iq = Some(m)),
            Chip::R8812a | Chip::R8821a => iqk88xxa::calibrar(&mut self.e, &self.radio, &self.sintonia),
        };
        self.anotar_fallo("calibrar el canal", r);
        self.seguimiento.olvidar();
        let r = self.poner_potencias();
        self.anotar_fallo("volver a poner las potencias", r);
    }

    fn puesta(&self, id: u16) -> Option<usize> {
        self.estaciones.iter().position(|p| p.estacion.id == id)
    }

    fn macid_libre(&self) -> Option<u8> {
        (1..MACIDS).find(|m| self.estaciones.iter().all(|p| p.macid != *m))
    }

    fn escribir_direccion(&mut self, registro: u32, mac: Mac) {
        for (i, b) in mac.into_iter().enumerate() {
            self.e.regs.e8(registro + i as u32, b);
        }
    }

    fn tipo_de_red(&mut self, tipo: u32) {
        self.e.regs.poner_campo32(reg::CR, reg::NET_TYPE_MASK, tipo);
    }

    fn aplicar_filtro(&mut self) -> Result<(), Fallo> {
        let monitor = self.interfaz.is_some_and(|i| i.modo == Modo::Monitor);
        let mut v = self.filtro_base;
        if monitor || self.filtro.ajenas {
            v |= reg::RCR_AAP;
        }
        if monitor || self.filtro.fcs_mal {
            v |= reg::RCR_ACRC32;
        }
        if monitor || self.filtro.todos_los_grupos {
            v |= reg::RCR_AM;
        }
        // Buscando se oyen las balizas de todos.
        if self.busqueda.is_some() {
            v &= !reg::RCR_CBSSID_BCN;
        }
        self.e.regs.e32(reg::RCR, v);
        let mut control = if monitor || self.filtro.control { 0xffff } else { self.mapa_control };
        if self.formador.is_some_and(|f| f.multiple) {
            control |= haces::FILTRO_DE_SONDEO;
        }
        self.e.regs.e16(reg::RXFLTMAP1, control);
        self.e.regs.comprobar("elegir qué tramas recibir")
    }

    fn entrar_en_ahorro(&mut self) -> Result<(), Fallo> {
        // El reparto de reposo se pone antes de que el firmware se duerma.
        self.dormido = true;
        self.repartir_con_bt();
        if let Err(f) = ordenes::ahorro(&mut self.e, true, self.ahorro.dormir_dtims.max(1)) {
            self.dormido = false;
            return Err(f);
        }
        Ok(())
    }

    fn salir_del_ahorro(&mut self) -> Result<(), Fallo> {
        if !self.dormido {
            return Ok(());
        }
        self.dormido = false;
        ordenes::ahorro(&mut self.e, false, 1)?;
        // Hasta que el MAC deja de apagarse solo no se puede transmitir.
        let e = &mut self.e;
        if !espera::hasta(100_000, || e.regs.l32(0x0604) & (1 << 7) == 0) {
            return Err(Fallo::nuevo(Causa::PlazoVencido, "el firmware no salió del ahorro de energía"));
        }
        // Lo que el Bluetooth hizo mientras tanto.
        self.bt.preguntar(&mut self.e)?;
        self.bt_cambio = true;
        Ok(())
    }

    fn poner_estado_de(&mut self, i: usize, nueva_lista: bool) -> Result<(), Fallo> {
        let Some(p) = self.estaciones.get(i) else {
            return Ok(());
        };
        let (mut tasas, macid, lista) = (p.perfil.tasas, p.macid, p.estado >= EstadoEstacion::Asociada);
        tasas.mascara = dinamico::mascara_por_senal(tasas.mascara, p.nivel_senal);
        if lista {
            ordenes::informar_tasas(&mut self.e, &tasas, nueva_lista)?;
            ordenes::estado_medio(&mut self.e, macid, true)?;
        }
        Ok(())
    }

    fn baliza_al_chip(&mut self) -> Result<(), Fallo> {
        let Some(b) = self.baliza.as_ref() else {
            return Ok(());
        };
        reservadas::de_punto(&mut self.e, b, &self.pendientes, self.sintonia.g5)
    }

    fn informe_nuevo(&mut self, marca: u32, estacion: Option<u16>) -> u16 {
        self.cuenta_informes = self.cuenta_informes.wrapping_add(1);
        let numero = (self.cuenta_informes & 0x3f) << 2;
        // El que llevaba este número y nunca tuvo respuesta se da por perdido.
        if let Some(i) = self.informes.iter().position(|x| x.0 == numero) {
            let (_, marca, estacion) = self.informes.remove(i);
            self.sin_respuesta.push(Enviada { marca, estacion, tramas: 1, ..Enviada::default() });
        }
        self.informes.push((numero, marca, estacion));
        numero
    }

    fn del_firmware(&mut self, datos: &[u8], n: &mut Novedades) {
        match ordenes::interpretar(datos) {
            Some(Mensaje::Entrega { numero, bien }) => {
                if let Some(i) = self.informes.iter().position(|x| x.0 == numero) {
                    let (_, marca, estacion) = self.informes.remove(i);
                    n.enviadas.push(Enviada { marca, estacion, acusada: bien, tramas: 1, acusadas: u16::from(bien), ..Enviada::default() });
                }
                if !bien {
                    self.cuentas.tx_errores += 1;
                }
            }
            Some(Mensaje::Tasa { macid, tasa, gi_corto, ancho }) => {
                self.seguimiento.tasa(tasa);
                if let Some(p) = self.estaciones.iter_mut().find(|p| p.macid == macid) {
                    p.medidas.tasa_tx = tramas::tasa_de(u32::from(tasa), u32::from(ancho), gi_corto);
                    p.codigo_tx = Some(tasa);
                }
            }
            Some(Mensaje::CambioDeCanal { canal, llego }) => self.cambio_de_canal(canal, llego, n),
            Some(Mensaje::FinDeBusqueda { bien }) => self.terminar_busqueda(!bien),
            Some(Mensaje::Bluetooth(datos)) => match self.bt.mensaje(&mut self.e, &datos) {
                Ok(cambio) => self.bt_cambio |= cambio,
                Err(f) => self.e.anotar(f.texto),
            },
            _ => {}
        }
    }

    /// Lo que se mide de las tramas del punto al que se está conectado: sus
    /// balizas y su desvío de frecuencia.
    fn del_punto(&mut self, r: &descriptor::Recibido<'_>, trama: &[u8], chip: Chip) {
        let Some(&control) = trama.first() else { return };
        // Las de control no llevan quién las manda donde las demás.
        if !self.enlace.asociado || control & 0x0c == 0x04 || trama.get(10..16) != Some(&self.enlace.bssid[..]) {
            return;
        }
        if control == 0x80 {
            self.balizas = self.balizas.saturating_add(1);
        }
        // Acción VHT «Group ID Management»: la tabla de grupos para sondeos de
        // varios.
        if control == 0xd0 && self.formador.is_some_and(|f| f.multiple) && trama.get(24..26) == Some(&[21, 1][..]) {
            if let Some(tabla) = trama.get(26..50).and_then(|t| <&[u8; 24]>::try_from(t).ok()) {
                haces::grupos(&mut self.e, tabla);
            }
        }
        if let Some(d) = r.phy.and_then(|phy| tramas::desvio(phy, chip, r.tasa)) {
            self.dinamico.desvio(d);
        }
    }

    fn bloque_recibido(&mut self, bloque: &[u8], n: &mut Novedades) {
        let desc = self.e.par.desc_rx;
        let chip = self.e.chip();
        let mut resto = bloque;
        while let Some((r, siguiente)) = descriptor::leer(resto, desc) {
            if r.del_firmware {
                self.del_firmware(r.trama, n);
            } else if let Some(mut t) = tramas::recibir(&r, self.mhz, chip, self.radio.caminos) {
                self.cuentas.rx_tramas += 1;
                self.cuentas.rx_bytes += t.datos.len() as u64;
                if r.crc_mal || r.icv_mal {
                    self.cuentas.rx_errores += 1;
                }
                t.interfaz = self.interfaz.map(|i| i.id);
                if !r.crc_mal && !r.icv_mal {
                    self.del_punto(&r, &t.datos, chip);
                }
                if let Some(origen) = t.datos.get(10..16) {
                    if let Some(p) = self.estaciones.iter_mut().find(|p| p.estacion.mac == origen) {
                        t.estacion = Some(p.estacion.id);
                        if t.senal != 0 {
                            let antes = p.medidas.senal;
                            p.medidas.senal = if antes == 0 { t.senal } else { ((i16::from(antes) * 7 + i16::from(t.senal)) / 8) as i8 };
                        }
                        self.dinamico.oida(t.senal_antena);
                        p.medidas.tasa_rx = t.tasa;
                        p.medidas.sin_actividad_ms = 0;
                    }
                }
                if t.datos.first().is_some_and(|&b| (b >> 2) & 3 == 2) {
                    self.trafico = self.trafico.saturating_add(1);
                }
                n.tramas.push(t);
            }
            resto = match resto.get(siguiente..) {
                Some(r) if !r.is_empty() => r,
                _ => break,
            };
        }
    }

    fn capacidades_de_banda(&self, banda: Banda) -> CapacidadesBanda {
        let chip = self.e.chip();
        let cadenas = self.radio.flujos;
        let ldpc = matches!(chip, Chip::R8822b | Chip::R8822c | Chip::R8814a);
        let tx_stbc = chip == Chip::R8822c && cadenas > 1;
        let anchos = self.radio.efuse.anchos;
        let de_40 = anchos == 0 || anchos & 0x02 != 0;
        let g5 = banda == Banda::G5;

        let numeros: Vec<u8> = if g5 {
            (36..=64).step_by(4).chain((100..=144).step_by(4)).chain((149..=177).step_by(4)).collect()
        } else {
            (1..=14).collect()
        };
        let canales = numeros
            .into_iter()
            .filter_map(|n| mhz_de(banda, n))
            .map(|mhz| CanalChip { mhz, potencia_max: 30, limites: 0 })
            .collect();

        let mut ht = [0u8; 26];
        // SGI en 20 MHz, A-MSDU de 7935 y un flujo de STBC al recibir.
        let mut cap: u16 = 0x0020 | 0x0800 | 0x0100;
        if ldpc {
            cap |= 0x0001;
        }
        if tx_stbc {
            cap |= 0x0080;
        }
        if de_40 {
            cap |= 0x0002 | 0x1000 | 0x0040;
        }
        ht[..2].copy_from_slice(&cap.to_le_bytes());
        // A-MPDU de 64 KB con 2 µs entre MPDU.
        ht[2] = 3 | (4 << 2);
        for i in 0..cadenas.min(4) {
            ht[3 + i] = 0xff;
        }
        ht[7] = 0x01;
        ht[13..15].copy_from_slice(&(150 * cadenas as u16).to_le_bytes());
        ht[15] = 0x01;

        let vht = g5.then(|| {
            let mut v = [0u8; 12];
            // MPDU de 11454, SGI en 80, STBC al recibir, HTC y A-MPDU de 1 MB.
            let mut cap: u32 = 0x0000_0002 | 0x0000_0020 | 0x0000_0100 | 0x0040_0000 | 0x0380_0000;
            if ldpc {
                cap |= 0x0000_0010;
            }
            if cadenas > 1 {
                cap |= 0x0000_0080;
            }
            cap |= haces::capacidad(chip, cadenas);
            v[..4].copy_from_slice(&cap.to_le_bytes());
            let mut mapa = 0u16;
            for i in 0..8 {
                mapa |= (if i < cadenas { 2 } else { 3 }) << (2 * i);
            }
            let maxima = (390 * cadenas as u16).to_le_bytes();
            v[4..6].copy_from_slice(&mapa.to_le_bytes());
            v[6..8].copy_from_slice(&maxima);
            v[8..10].copy_from_slice(&mapa.to_le_bytes());
            v[10..12].copy_from_slice(&maxima);
            v
        });

        CapacidadesBanda { banda, canales, tasas: if g5 { 0x0ff0 } else { 0x0fff }, ht: Some(ht), vht, he: None, he_6ghz: None, eht: None }
    }
}

impl Comun for Modulo {
    fn describir(&self) -> String {
        let c = &self.cuentas;
        format!(
            "{} corte {}, placa {:#04x}, firmware {}\nradio {}, canal {} ({}), país {}{}\n{} estación(es); recibidas {} ({} mal), enviadas {} ({} sin entrega); {} órdenes al firmware\n{}",
            self.e.par.nombre,
            self.e.corte,
            self.radio.efuse.rfe,
            firmware::version(&self.micro),
            match (self.encendido, self.en_reposo, self.tapada) {
                (_, _, true) => "cortada por su interruptor",
                (true, true, _) => "en reposo (sin conexión)",
                (true, false, _) => "encendida",
                (false, _, _) => "apagada",
            },
            self.sintonia.central,
            if self.sintonia.g5 { "5 GHz" } else { "2.4 GHz" },
            self.pais[0] as char,
            self.pais[1] as char,
            self.estaciones.len(),
            c.rx_tramas,
            c.rx_errores,
            c.tx_tramas,
            c.tx_errores,
            self.e.ordenes.enviadas,
            self.e.regs.bus.describir()
        )
    }

    fn diario(&self) -> Vec<String> {
        self.arranque.iter().chain(&self.e.diario).cloned().collect()
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut hecho = Vec::new();
        if self.encendido && !self.ausente {
            match self.detener() {
                Ok(()) => hecho.push("radio apagada; las conexiones y las claves se pierden".to_string()),
                Err(f) => hecho.push(format!("apagar la radio: {}", f.texto)),
            }
            // Para reanudar hay que volver a encender.
            self.encendido = true;
        }
        self.suspendido = true;
        hecho
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.suspendido = false;
        let mut notas = Vec::new();
        let estaba = self.encendido;
        self.encendido = false;
        if self.e.regs.l32(0x00f0) == u32::MAX {
            self.ausente = true;
            return Err(Fallo::nuevo(Causa::Ausente, "el chip no responde al reanudar"));
        }
        let _ = self.e.regs.comprobar("leer al reanudar");
        if estaba {
            self.arrancar()?;
            self.encendido = true;
            notas.push("el chip se volvió a encender; hay que poner de nuevo interfaces, canal y claves".to_string());
        }
        Ok(Reanudacion { retomado: estaba, perdidas: 0, notas })
    }
}

impl ControladorWifi for Modulo {
    fn chip(&self) -> String {
        format!("{} (corte {}, firmware {})", self.e.par.nombre, self.e.corte, firmware::version(&self.micro))
    }

    fn mac(&self) -> Mac {
        self.radio.efuse.mac
    }

    fn capacidades(&self) -> Capacidades {
        let mascara = (1u8 << self.radio.flujos) - 1;
        let mut bandas = alloc::vec![self.capacidades_de_banda(Banda::G2)];
        if self.e.par.bandas_5 {
            bandas.push(self.capacidades_de_banda(Banda::G5));
        }
        let busca = busqueda::la_admite(&self.e, &self.micro);
        Capacidades {
            reparto: Reparto::Equipo,
            descarga: descarga::TASA | descarga::AHORRO | descarga::BALIZA | if busca { descarga::BUSQUEDA } else { 0 },
            nombres_por_busqueda: if busca { busqueda::NOMBRES as u8 } else { 0 },
            extra_busqueda: if busca { busqueda::extra_maximo(&self.e, &self.micro) } else { 0 },
            sabe: sabe::PUNTO_ACCESO | sabe::MONITOR | sabe::INYECTAR,
            bandas,
            cifrados: alloc::vec![Cifrado::Wep40, Cifrado::Wep104, Cifrado::Tkip, Cifrado::Ccmp128],
            combinaciones: alloc::vec![
                Combinacion { estaciones: 1, puntos: 0, total: 1, canales: 1 },
                Combinacion { estaciones: 0, puntos: 1, total: 1, canales: 1 },
            ],
            antenas_tx: mascara,
            antenas_rx: mascara,
            ventana_rx: 64,
            ventana_tx: 64,
            mtu_maximo: 2304,
            max_estaciones: u16::from(MACIDS - 1),
            pais: self.radio.efuse.pais,
            ..Capacidades::default()
        }
    }

    fn encender(&mut self) -> Result<(), Fallo> {
        if self.encendido {
            return Ok(());
        }
        if self.suspendido {
            return Err(Fallo::nuevo(Causa::Suspendido, "el chip está suspendido"));
        }
        if encendido::radio_tapada(&mut self.e) == Some(true) {
            self.tapada = true;
            return Err(Fallo::nuevo(Causa::Argumento, "la radio está apagada con su interruptor o su tecla"));
        }
        self.tapada = false;
        if let Err(f) = self.arrancar() {
            let _ = self.detener();
            return Err(f);
        }
        self.encendido = true;
        Ok(())
    }

    fn apagar(&mut self) -> Result<(), Fallo> {
        if !self.encendido {
            return Ok(());
        }
        let r = self.salir_del_ahorro();
        self.anotar_fallo("salir del ahorro", r);
        self.detener()
    }

    fn atender(&mut self, numero: u32, paquete: &Paquete) -> Novedades {
        let mut n = Novedades::default();
        self.avisar_fin_de_busqueda(&mut n);
        if !self.encendido || self.suspendido || self.en_reposo {
            return n;
        }
        let mut bloques = Vec::new();
        if self.e.regs.bus.atender(numero, paquete.datos, &mut bloques) {
            n.hay_lugar = 0x0f;
        }
        for bloque in &bloques {
            self.bloque_recibido(bloque, &mut n);
        }
        n.enviadas.append(&mut self.sin_respuesta);
        if core::mem::take(&mut self.bt_cambio) {
            self.repartir_con_bt();
        }
        self.avisar_fin_de_busqueda(&mut n);
        n
    }

    fn revisar(&mut self) -> Novedades {
        let mut n = Novedades::default();
        self.avisar_fin_de_busqueda(&mut n);
        if self.ausente || self.suspendido {
            return n;
        }
        if self.e.regs.bus.ausente() || self.e.regs.l32(0x00f0) == u32::MAX {
            self.ausente = true;
            return n;
        }
        let _ = self.e.regs.comprobar("revisar el chip");
        if let Some(tapada) = encendido::radio_tapada(&mut self.e)
            && tapada != self.tapada
        {
            self.tapada = tapada;
            n.eventos.push(Evento::Interruptor(Interruptor { apagada: tapada }));
        }
        if !self.encendido || self.en_reposo {
            return n;
        }
        if self.puede_reposar() {
            self.ociosa = self.ociosa.saturating_add(1);
            if self.ociosa >= ESPERA_DE_REPOSO {
                let r = self.reposar();
                self.anotar_fallo("apagar la radio sin conexión", r);
                return n;
            }
        } else {
            self.ociosa = 0;
        }
        // El firmware avisa en este registro de que se cayó.
        if self.e.regs.l8(0x0084) == 1 {
            let motivo = String::from("el firmware del adaptador se cayó");
            self.e.anotar(motivo.clone());
            let _ = self.detener();
            match self.arrancar() {
                Ok(()) => {
                    self.encendido = true;
                    n.eventos.push(Evento::Rearrancado { motivo });
                }
                Err(f) => {
                    self.e.anotar(format!("volver a arrancar el chip: {}", f.texto));
                    let _ = self.detener();
                    self.ausente = true;
                }
            }
            return n;
        }
        for p in &mut self.estaciones {
            p.medidas.sin_actividad_ms = p.medidas.sin_actividad_ms.saturating_add(1000);
        }
        if let Some(b) = &mut self.busqueda {
            b.segundos = b.segundos.saturating_add(1);
            if b.segundos >= PACIENCIA_DE_BUSQUEDA {
                self.e.anotar(String::from("el firmware no terminó de buscar"));
                self.abandonar_busqueda();
                self.avisar_fin_de_busqueda(&mut n);
            }
        }
        let trafico = core::mem::take(&mut self.trafico);
        let asociada = self.interfaz.is_some_and(|i| i.modo == Modo::Estacion) && self.enlace.asociado;
        if !self.dormido && self.bt.activo() {
            let w = self.wifi_para_bt();
            let r = self.bt.vuelta(&mut self.e, &w, trafico);
            self.anotar_fallo("seguir al Bluetooth", r);
            self.bt_cambio = false;
        }
        if self.dormido {
            if trafico > 8 || self.bt.exige_despierto() {
                let r = self.salir_del_ahorro();
                self.anotar_fallo("salir del ahorro", r);
            }
            return n;
        }
        self.revisar_haces();
        self.contar_balizas();
        if !self.recorriendo && self.activo.is_some() {
            self.ajustar_al_entorno();
        }
        if self.ahorro.activo && asociada && !self.recorriendo && trafico == 0 && !self.bt.exige_despierto() {
            let r = self.entrar_en_ahorro();
            self.anotar_fallo("entrar en ahorro", r);
        }
        n
    }

    fn transmitir(&mut self, envio: &Envio<'_>) -> Result<(), ErrorTx> {
        if self.ausente {
            return Err(ErrorTx::Ausente);
        }
        if self.suspendido {
            return Err(ErrorTx::Suspendido);
        }
        if !self.encendido {
            return Err(ErrorTx::Desconocida);
        }
        if envio.formato != Formato::Dot11 || envio.fuera_de_canal.is_some_and(|f| f != self.mhz) {
            return Err(ErrorTx::NoSoportado);
        }
        if envio.datos.len() < 24 || envio.datos.len() > 2352 {
            return Err(ErrorTx::Medida);
        }
        if self.interfaz.is_none_or(|i| i.id != envio.interfaz) {
            return Err(ErrorTx::Desconocida);
        }
        if let Err(f) = self.despertar() {
            self.e.anotar(f.texto);
            return Err(ErrorTx::Ausente);
        }
        // Fuera del canal de la conexión los datos esperan.
        if self.busqueda.as_ref().is_some_and(|b| b.fuera) && envio.datos[0] & 0x0c == 0x08 {
            return Err(ErrorTx::ColaLlena);
        }
        self.salir_del_ahorro().map_err(|_| ErrorTx::Ausente)?;
        let puesta = match envio.estacion {
            Some(id) => Some(self.puesta(id).ok_or(ErrorTx::Desconocida)?),
            None => None,
        };
        let cifrado = match envio.clave {
            None => 0,
            Some((indice, de_estacion)) => {
                let quien = if de_estacion { envio.estacion } else { None };
                let tipo = self.claves.buscar(envio.interfaz, quien, indice).ok_or(ErrorTx::Desconocida)?;
                claves::codigo_de_envio(tipo)
            }
        };
        let informe = (envio.marca != 0).then(|| self.informe_nuevo(envio.marca, envio.estacion));
        let p = puesta.and_then(|i| self.estaciones.get(i));
        let destino = Destino {
            perfil: p.map(|p| &p.perfil),
            macid: p.map_or(0, |p| p.macid),
            g5: self.sintonia.g5,
            tasas_basicas: self.enlace.tasas_basicas,
            cifrado,
            rts: self.umbral_rts.is_some_and(|u| envio.datos.len() > usize::from(u)),
            informe,
            punto_de_acceso: self.interfaz.is_some_and(|i| i.modo == Modo::PuntoAcceso),
        };
        let (cola, info) = tramas::armar_envio(envio, envio.datos, &destino).ok_or(ErrorTx::Medida)?;
        match self.e.mandar(cola, &info, envio.datos) {
            Ok(()) => {
                self.cuentas.tx_tramas += 1;
                self.cuentas.tx_bytes += envio.datos.len() as u64;
                if cola != Cola::Gestion {
                    self.trafico = self.trafico.saturating_add(1);
                }
                Ok(())
            }
            Err(f) => {
                if let Some(numero) = informe {
                    self.informes.retain(|x| x.0 != numero);
                }
                Err(match f.causa {
                    Causa::Lleno => ErrorTx::ColaLlena,
                    Causa::Argumento => ErrorTx::Medida,
                    _ => {
                        self.e.anotar(f.texto);
                        ErrorTx::Ausente
                    }
                })
            }
        }
    }

    fn poner_interfaz(&mut self, interfaz: &Interfaz) -> Result<(), Fallo> {
        self.exigir_encendido()?;
        if self.interfaz.is_some_and(|i| i.id != interfaz.id) {
            return Err(Fallo::no_soportado("más de una interfaz a la vez"));
        }
        self.despertar()?;
        self.interfaz = Some(*interfaz);
        self.escribir_interfaz(interfaz)
    }

    fn quitar_interfaz(&mut self, id: u8) -> Result<(), Fallo> {
        if self.interfaz.is_none_or(|i| i.id != id) {
            return Err(sin_interfaz());
        }
        self.despertar()?;
        self.salir_del_ahorro()?;
        if self.baliza.is_some() {
            self.fijar_baliza(id, 0, None)?;
        }
        for p in core::mem::take(&mut self.estaciones) {
            ordenes::estado_medio(&mut self.e, p.macid, false)?;
        }
        self.claves.vaciar(&mut self.e)?;
        self.tipo_de_red(0);
        self.escribir_direccion(reg::BSSID, [0; 6]);
        self.interfaz = None;
        self.enlace = Enlace::default();
        self.aplicar_filtro()
    }

    fn poner_contexto(&mut self, id: u8, canal: &Canal) -> Result<(), Fallo> {
        self.exigir_encendido()?;
        self.despertar()?;
        self.sintonizar(canal)?;
        match self.contextos.iter_mut().find(|c| c.0 == id) {
            Some(c) => c.1 = *canal,
            None => self.contextos.push((id, *canal)),
        }
        self.activo = Some(id);
        Ok(())
    }

    fn quitar_contexto(&mut self, id: u8) -> Result<(), Fallo> {
        self.contextos.retain(|c| c.0 != id);
        if self.activo == Some(id) {
            self.activo = None;
            if let Some(&(otro, canal)) = self.contextos.first() {
                self.sintonizar(&canal)?;
                self.activo = Some(otro);
            }
        }
        Ok(())
    }

    fn ligar_contexto(&mut self, interfaz: u8, _enlace: u8, contexto: Option<u8>) -> Result<(), Fallo> {
        if self.interfaz.is_none_or(|i| i.id != interfaz) {
            return Err(sin_interfaz());
        }
        let Some(id) = contexto else {
            return Ok(());
        };
        let canal = self
            .contextos
            .iter()
            .find(|c| c.0 == id)
            .map(|c| c.1)
            .ok_or_else(|| Fallo::nuevo(Causa::Argumento, "ese contexto de canal no está puesto"))?;
        if self.activo != Some(id) {
            self.despertar()?;
            self.sintonizar(&canal)?;
            self.activo = Some(id);
        }
        Ok(())
    }

    fn fijar_region(&mut self, region: &Region) -> Result<(), Fallo> {
        self.pais = region.pais;
        if self.encendido && self.activo.is_some() {
            self.poner_potencias()?;
        }
        Ok(())
    }

    fn fijar_potencia(&mut self, _interfaz: u8, dbm: i8) -> Result<(), Fallo> {
        self.radio.potencias.no_pasar_de(dbm);
        // Sin canal puesto se aplica al sintonizar.
        if !self.encendido || self.en_reposo || self.activo.is_none() {
            return Ok(());
        }
        self.salir_del_ahorro()?;
        self.poner_potencias()
    }

    fn fijar_antenas(&mut self, tx: u8, rx: u8) -> Result<(), Fallo> {
        let todas = (1u8 << self.radio.flujos) - 1;
        if tx == 0 || rx == 0 || (tx | rx) & !todas != 0 {
            return Err(Fallo::nuevo(Causa::Argumento, "antenas que el chip no tiene"));
        }
        if (tx, rx) == (self.radio.antena_tx, self.radio.antena_rx) {
            return Ok(());
        }
        self.radio.antena_tx = tx;
        self.radio.antena_rx = rx;
        // Apagado o en reposo, se pone al encenderlo.
        if !self.encendido || self.en_reposo {
            return Ok(());
        }
        self.poner_antenas()
    }

    fn fijar_umbrales(&mut self, rts: Option<u16>, fragmentar: Option<u16>) -> Result<(), Fallo> {
        if fragmentar.is_some() {
            return Err(Fallo::no_soportado("fragmentar"));
        }
        self.umbral_rts = rts;
        Ok(())
    }

    fn tsf(&mut self, interfaz: u8) -> Option<u64> {
        if !self.encendido || self.en_reposo || self.interfaz.is_none_or(|i| i.id != interfaz) {
            return None;
        }
        let bajo = self.e.regs.l32(reg::TSFTR);
        let alto = self.e.regs.l32(reg::TSFTR + 4);
        self.e.regs.comprobar("leer el reloj de la red").ok()?;
        Some(u64::from(alto) << 32 | u64::from(bajo))
    }

    fn buscar(&mut self, que: &Buscar) -> Result<(), Fallo> {
        self.exigir_encendido()?;
        if !busqueda::la_admite(&self.e, &self.micro) {
            return Err(Fallo::no_soportado("buscar por su cuenta"));
        }
        let Some(i) = self.interfaz.filter(|i| i.id == que.interfaz) else {
            return Err(sin_interfaz());
        };
        if i.modo == Modo::PuntoAcceso {
            return Err(Fallo::no_soportado("buscar siendo punto de acceso"));
        }
        if self.busqueda.is_some() {
            return Err(Fallo::nuevo(Causa::Lleno, "ya se está buscando"));
        }
        self.despertar()?;
        let asociado = i.modo == Modo::Estacion && self.enlace.asociado;
        let casa = asociado.then_some((self.sintonia, self.mhz));
        self.recorriendo(que.interfaz, true);
        self.busqueda = Some(EnCurso {
            interfaz: que.interfaz,
            casa,
            mhz_antes: self.mhz,
            fuera: false,
            g5: self.sintonia.g5,
            segundos: 0,
        });
        self.escribir_direccion(reg::MAC_ADDR, que.mac);
        let mut r = self.aplicar_filtro();
        if r.is_ok() && busqueda::avisa_al_firmware(&self.e, &self.micro) {
            r = ordenes::aviso_de_busqueda(&mut self.e, true);
        }
        if r.is_ok() {
            r = busqueda::pedir(&mut self.e, &self.micro, que, casa.map(|c| c.0));
        }
        if r.is_err() {
            self.terminar_busqueda(true);
            // El error se devuelve: no hay búsqueda cuyo fin avisar.
            self.fin_de_busqueda = None;
        }
        r
    }

    fn cancelar_busqueda(&mut self, interfaz: u8) -> Result<(), Fallo> {
        if self.busqueda.as_ref().is_some_and(|b| b.interfaz == interfaz) {
            self.abandonar_busqueda();
        }
        Ok(())
    }

    fn recorriendo(&mut self, _interfaz: u8, si: bool) {
        if si && self.encendido && !self.suspendido {
            let r = self.despertar();
            self.anotar_fallo("encender para buscar", r);
        }
        self.recorriendo = si;
        if self.encendido && !self.en_reposo {
            self.dinamico.recorrido(&mut self.e, self.radio.caminos, si);
        }
        if si {
            let r = self.salir_del_ahorro();
            self.anotar_fallo("salir del ahorro", r);
        }
        if self.encendido {
            self.repartir_con_bt();
        }
    }

    fn configurar_enlace(&mut self, interfaz: u8, enlace: &Enlace, cambios: u32) -> Result<(), Fallo> {
        self.exigir_encendido()?;
        let Some(i) = self.interfaz.filter(|i| i.id == interfaz) else {
            return Err(sin_interfaz());
        };
        self.despertar()?;
        self.salir_del_ahorro()?;
        let antes_asociado = self.enlace.asociado;
        self.enlace = enlace.clone();
        let punto = i.modo == Modo::PuntoAcceso;
        if cambios & cambio::BSSID != 0 {
            self.escribir_direccion(reg::BSSID, enlace.bssid);
        }
        if cambios & (cambio::EDCA | cambio::ERP) != 0 {
            let ranura: u8 = if self.sintonia.g5 || enlace.ranura_corta { 9 } else { 20 };
            let sifs: u8 = if self.sintonia.g5 { 16 } else { 10 };
            self.e.regs.e8(0x051b, ranura);
            // Un registro por categoría: voz, video, mejor esfuerzo y fondo.
            for (registro, acceso) in [(0x0500u32, 3), (0x0504, 2), (0x0508, 1), (0x050c, 0)] {
                let p = enlace.edca[acceso];
                let aifs = p.aifsn.saturating_mul(ranura).saturating_add(sifs);
                let exponente = |v: u16| 16 - v.leading_zeros();
                let v = u32::from(aifs) | (exponente(p.cw_min) << 8) | (exponente(p.cw_max) << 12) | (u32::from(p.txop & 0x7ff) << 16);
                self.e.regs.e32(registro, v);
            }
        }
        if cambios & cambio::BALIZA != 0 && punto {
            self.e.regs.e16(0x0554, enlace.intervalo);
        }
        if cambios & cambio::ASOCIADO != 0 && !punto {
            if enlace.asociado {
                self.tipo_de_red(2);
                self.e.regs.poner_campo32(reg::AID, reg::AID_MASK, u32::from(enlace.aid));
                reservadas::de_estacion(&mut self.e, i.mac, enlace.bssid, enlace.aid, self.sintonia.g5)?;
                if let Some(p) = self.estaciones.iter().find(|p| p.estacion.mac == enlace.bssid) {
                    let macid = p.macid;
                    ordenes::puerto_por_defecto(&mut self.e, macid)?;
                }
                self.calibrar();
            } else if antes_asociado {
                self.tipo_de_red(0);
                self.e.regs.poner_campo32(reg::AID, reg::AID_MASK, 0);
            }
            self.repartir_con_bt();
            self.revisar_haces();
        }
        self.e.regs.comprobar("configurar el enlace")
    }

    fn estacion(&mut self, estacion: &Estacion, estado: EstadoEstacion) -> Result<(), Fallo> {
        self.exigir_encendido()?;
        self.despertar()?;
        self.salir_del_ahorro()?;
        let existente = self.puesta(estacion.id);
        let macid = match existente {
            Some(i) => self.estaciones.get(i).map_or(0, |p| p.macid),
            None => self.macid_libre().ok_or_else(|| Fallo::nuevo(Causa::Lleno, "el chip no admite más estaciones"))?,
        };
        let perfil = tramas::perfil(estacion, macid, self.sintonia.g5, self.sintonia.ancho, self.radio.flujos as u8);
        match existente.and_then(|i| self.estaciones.get_mut(i)) {
            Some(p) => {
                p.estacion = estacion.clone();
                p.estado = estado;
                p.perfil = perfil;
            }
            None => {
                self.calibrar();
                self.estaciones.push(Puesta { estacion: estacion.clone(), estado, macid, perfil, medidas: MedidasEstacion::default(), codigo_tx: None, nivel_senal: 0 });
            }
        }
        match self.puesta(estacion.id) {
            Some(i) => self.poner_estado_de(i, estado == EstadoEstacion::Asociada),
            None => Ok(()),
        }
    }

    fn quitar_estacion(&mut self, id: u16) -> Result<(), Fallo> {
        let Some(i) = self.puesta(id) else {
            return Ok(());
        };
        self.salir_del_ahorro()?;
        let p = self.estaciones.remove(i);
        ordenes::estado_medio(&mut self.e, p.macid, false)?;
        self.claves.quitar_estacion(&mut self.e, id)
    }

    fn poner_clave(&mut self, clave: &Clave) -> Result<UsoClave, Fallo> {
        self.exigir_encendido()?;
        if self.interfaz.is_none_or(|i| i.id != clave.interfaz) {
            return Err(sin_interfaz());
        }
        let mac = match clave.estacion {
            Some(id) => {
                let i = self.puesta(id).ok_or_else(|| Fallo::nuevo(Causa::Argumento, "clave para una estación que no está"))?;
                self.estaciones.get(i).map_or([0; 6], |p| p.estacion.mac)
            }
            None => [0xff; 6],
        };
        self.despertar()?;
        self.claves.poner(&mut self.e, clave, mac)
    }

    fn quitar_clave(&mut self, interfaz: u8, estacion: Option<u16>, _enlace: u8, indice: u8) -> Result<(), Fallo> {
        self.exigir_encendido()?;
        // En reposo el chip no guarda claves.
        if self.en_reposo {
            return Ok(());
        }
        self.claves.quitar(&mut self.e, interfaz, estacion, indice)
    }

    fn agregacion(&mut self, estacion: u16, _tid: u8, _que: AccionBa) -> Result<u16, Fallo> {
        // El MAC contesta los bloques de acuse y junta las tramas que van
        // marcadas como agregables: no hay nada que programar por sesión.
        self.puesta(estacion).ok_or_else(|| Fallo::nuevo(Causa::Argumento, "esa estación no está puesta"))?;
        Ok(0)
    }

    fn ahorro(&mut self, interfaz: u8, como: &Ahorro) -> Result<(), Fallo> {
        if self.interfaz.is_none_or(|i| i.id != interfaz) {
            return Err(sin_interfaz());
        }
        self.ahorro = *como;
        if !como.activo {
            self.salir_del_ahorro()?;
        }
        Ok(())
    }

    fn medidas(&mut self, estacion: u16) -> Option<MedidasEstacion> {
        self.puesta(estacion).and_then(|i| self.estaciones.get(i)).map(|p| p.medidas)
    }

    fn fijar_baliza(&mut self, interfaz: u8, _enlace: u8, baliza: Option<&Baliza>) -> Result<(), Fallo> {
        self.exigir_encendido()?;
        if self.interfaz.is_none_or(|i| i.id != interfaz || i.modo != Modo::PuntoAcceso) {
            return Err(sin_interfaz());
        }
        if baliza.is_some() {
            self.despertar()?;
        } else if self.en_reposo {
            return Ok(());
        }
        // Bit 22: emitir la baliza de las páginas reservadas.
        match baliza {
            Some(b) => {
                let nueva = self.baliza.is_none();
                self.baliza = Some(b.clone());
                if nueva {
                    self.calibrar();
                    self.e.regs.e16(0x0554, b.intervalo);
                }
                self.baliza_al_chip()?;
                self.e.regs.poner32(0x0420, 1 << 22);
            }
            None => {
                self.baliza = None;
                self.pendientes.clear();
                self.e.regs.quitar32(0x0420, 1 << 22);
            }
        }
        self.e.regs.comprobar("poner la baliza")
    }

    fn fijar_tim(&mut self, _interfaz: u8, aid: u16, hay: bool) -> Result<(), Fallo> {
        self.exigir_encendido()?;
        let estaba = self.pendientes.contains(&aid);
        if estaba == hay {
            return Ok(());
        }
        if hay {
            self.pendientes.push(aid);
        } else {
            self.pendientes.retain(|&a| a != aid);
        }
        self.baliza_al_chip()
    }

    fn filtrar(&mut self, filtro: &Filtro) -> Result<(), Fallo> {
        self.exigir_encendido()?;
        self.filtro = *filtro;
        self.despertar()?;
        self.aplicar_filtro()
    }

    fn contadores(&self) -> Contadores {
        self.cuentas.clone()
    }

    fn interruptor(&mut self) -> Interruptor {
        if !self.suspendido
            && !self.ausente
            && let Some(tapada) = encendido::radio_tapada(&mut self.e)
        {
            self.tapada = tapada;
        }
        Interruptor { apagada: self.tapada }
    }
}

impl Drop for Modulo {
    fn drop(&mut self) {
        if self.encendido && !self.suspendido && !self.ausente {
            let _ = self.salir_del_ahorro();
            let _ = self.detener();
        }
    }
}
