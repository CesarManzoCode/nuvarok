//! La máquina de políticas: un puerto conectado, sus papeles, su contrato y sus
//! modos. Aquí van lo común (envíos, relojes, intenciones, reinicios) y la
//! entrada de todo lo que pasa; cada papel está en su archivo.
//!
//! Solo hay una secuencia en curso a la vez. Lo que se quiere empezar (un canje,
//! un descubrimiento, renovar un PPS) queda como **intención** y arranca cuando
//! el puerto está libre; así ninguna secuencia pisa a otra.

mod alterno;
mod canjes;
mod fuente;
mod sumidero;

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::mensaje::{Cabecera, CabeceraExtendida, Mensaje, Sop, control, control_extendido, datos, extendido, modo_epr, objetos_extendidos};
use crate::pdo::{Pdo, Perfil, Peticion, bandera};
use crate::plazos;
use crate::vdm;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Energia {
    Fuente,
    Sumidero,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Datos {
    Anfitrion,
    Dispositivo,
}

/// Lo que anuncia la resistencia Rp de una fuente.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rp {
    Usb,
    Amp15,
    Amp30,
}

impl Rp {
    pub const fn ma(self) -> u32 {
        match self {
            Rp::Usb => 500,
            Rp::Amp15 => 1500,
            Rp::Amp30 => 3000,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Config {
    pub perfil: Perfil,
    /// Los PDO que ofrece como fuente; vacío: no puede ser fuente.
    pub fuente: Vec<u32>,
    pub rp_fuente: Rp,
    pub doble_energia: bool,
    pub doble_datos: bool,
    /// Asignaciones de pines de DisplayPort que la placa conecta (0 = sin DP).
    pub dp_pines: u8,
    /// Entrar en DisplayPort en cuanto el otro lado lo ofrezca.
    pub dp_automatico: bool,
    pub tbt: bool,
    pub usb4: bool,
}

/// Lo que hay que hacer en el puerto, en orden.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Accion {
    Transmitir(Mensaje),
    ReinicioDuro,
    /// Tomar de VBUS hasta esa corriente, con esa tensión ya negociada.
    Consumir { mv: u32, ma: u32 },
    DejarDeConsumir,
    /// Encender o apagar (y descargar) VBUS como fuente.
    Vbus(bool),
    /// Llevar la fuente propia a ese contrato.
    Tension { mv: u32, ma: u32 },
    /// Poner Rp (fuente) o Rd (sumidero) en CC.
    Terminaciones(Energia),
    Rp(Rp),
    Vconn(bool),
    /// Los papeles con que van las cabeceras y los GoodCRC.
    Papeles { energia: Energia, datos: Datos, revision: u8 },
    Suceso(Suceso),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Suceso {
    Contrato,
    Papeles,
    Identidad,
    Cable,
    Modos,
    Pantalla,
    Usb4,
    /// El otro lado no habla PD: queda lo que anuncia su Rp.
    SinPd,
    Fallo(String),
}

/// Lo que se espera del otro lado.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Espera {
    PeticionDelSumidero,
    Aceptacion,
    PsRdy,
    AceptaDatos,
    AceptaEnergia,
    FuenteApagada,
    FuenteEncendida,
    AceptaVconn,
    VconnListo,
    AceptaSuave,
    Vdm { sop: Sop, svid: u16, orden: u8 },
    EprReconocida,
    EprLograda,
    AceptaUsb4,
}

/// Lo que se hace cuando el envío en curso recibe su GoodCRC.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tras {
    Nada,
    Esperar(Espera, u64),
    CambiarDatos,
    CederEnergia,
    TomarEnergia,
    CambiarVconn,
    FuenteTransicion,
    ContratoDeFuente,
    CapacidadesDeFuente,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reloj {
    Respuesta,
    Envio,
    /// Capacidades: esperarlas (sumidero) o repetirlas (fuente).
    Capacidades,
    /// El siguiente paso de una secuencia de la fuente, un canje o un reinicio.
    Paso,
    Renovar,
    Mantener,
    /// Espera antes de que la fuente empiece, o reintento de una intención.
    Pausa,
}
const RELOJES: usize = 7;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Paso {
    Nada,
    AplicarTension,
    AnunciarListo,
    QuitarVbusParaCanje,
    AvisarApagada,
    AvisarEncendida,
    PrimerasCapacidades,
    QuitarVbusPorReinicio,
    DevolverVbus,
    RegresoDeVbus,
    ListoVconn,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Intencion {
    CanjeDatos,
    CanjeEnergia,
    CanjeVconn,
    CablePrimero,
    Identidad,
    Svids,
    Modos(u16),
    Entrar(u16, u8),
    Salir(u16, u8),
    EstadoDp,
    ConfigurarDp,
    Usb4,
    Epr,
    Renovar,
    Mantener,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fase {
    Desconectado,
    Negociando,
    Listo,
    Recuperando,
    SinPd,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pantalla {
    /// Asignación configurada (bit de `vdm::pines`; 0 = sin configurar).
    pub pin: u8,
    pub hpd: bool,
    /// Pulsos de HPD recibidos.
    pub irq: u32,
    pub dentro: bool,
}

/// Lo que se sabe del otro lado y de lo acordado. Se lee, no se escribe.
#[derive(Clone, Debug, Default)]
pub struct Conocido {
    /// Contrato como sumidero (lo pedido) o como fuente (lo concedido).
    pub contrato: Option<Peticion>,
    /// PDO de fuente que ofreció el otro lado.
    pub ofrecidos: Vec<u32>,
    pub identidad: Option<vdm::Identidad>,
    pub cable: Option<vdm::Identidad>,
    pub svids: Vec<u16>,
    /// (SVID, sus VDO de modo).
    pub modos: Vec<(u16, Vec<u32>)>,
    /// (SVID, posición) de los modos en que se entró.
    pub activos: Vec<(u16, u8)>,
    pub pantalla: Pantalla,
    pub usb4: bool,
    /// 1 = PD 2.0, 2 = PD 3.x; 0 sin PD.
    pub revision: u8,
}

pub struct Motor {
    conf: Config,
    fase: Fase,
    energia: Energia,
    datos: Datos,
    vconn: bool,
    revision: u8,
    /// Rp que anuncia el otro lado (como sumidero).
    rp_socio: Rp,
    ids: [u8; 3],
    recibidos: [Option<u8>; 3],
    envio: Option<Tras>,
    /// Lo que no salió porque había otro envío en curso.
    cola: VecDeque<(Mensaje, Tras)>,
    espera: Option<Espera>,
    relojes: [Option<u64>; RELOJES],
    paso: Paso,
    intenciones: VecDeque<Intencion>,
    /// La fuente ya bajó Rp y esperó antes de empezar.
    turno: bool,
    acciones: Vec<Accion>,
    pub conocido: Conocido,
    /// Trozos de un mensaje extendido: (tipo, largo, datos).
    trozos: Option<(u8, usize, Vec<u8>)>,
    cuenta_capacidades: u32,
    reinicios: u32,
    repeticiones: u32,
    epr: bool,
    mv_usuario: u32,
    mw_usuario: u32,
    vio_sin_vbus: bool,
}

impl Motor {
    pub fn nuevo(conf: Config) -> Motor {
        Motor {
            conf,
            fase: Fase::Desconectado,
            energia: Energia::Sumidero,
            datos: Datos::Dispositivo,
            vconn: false,
            revision: 2,
            rp_socio: Rp::Usb,
            ids: [0; 3],
            recibidos: [None; 3],
            envio: None,
            cola: VecDeque::new(),
            espera: None,
            relojes: [None; RELOJES],
            paso: Paso::Nada,
            intenciones: VecDeque::new(),
            turno: false,
            acciones: Vec::new(),
            conocido: Conocido::default(),
            trozos: None,
            cuenta_capacidades: 0,
            reinicios: 0,
            repeticiones: 0,
            epr: false,
            mv_usuario: 0,
            mw_usuario: 0,
            vio_sin_vbus: false,
        }
    }

    pub fn energia(&self) -> Energia {
        self.energia
    }
    pub fn datos(&self) -> Datos {
        self.datos
    }
    pub fn vconn(&self) -> bool {
        self.vconn
    }
    pub fn conectado(&self) -> bool {
        self.fase != Fase::Desconectado
    }
    /// En medio de un canje o de un reinicio duro: VBUS y CC pueden
    /// desaparecer sin que se haya desconectado nada.
    pub fn en_transicion(&self) -> bool {
        self.fase == Fase::Recuperando
            || matches!(self.espera, Some(Espera::AceptaEnergia | Espera::FuenteApagada | Espera::FuenteEncendida))
            || matches!(self.paso, Paso::QuitarVbusParaCanje | Paso::AvisarApagada | Paso::AvisarEncendida)
    }

    pub fn en_epr(&self) -> bool {
        self.epr
    }
    pub fn config(&self) -> &Config {
        &self.conf
    }

    /// Lo que hay que hacer en el puerto, en orden.
    pub fn acciones(&mut self) -> Vec<Accion> {
        core::mem::take(&mut self.acciones)
    }

    /// El instante (ms) en que hay que llamar a `tiempo`.
    pub fn proximo_plazo(&self) -> Option<u64> {
        self.relojes.iter().flatten().copied().min()
    }

    fn poner(&mut self, reloj: Reloj, cuando: u64) {
        self.relojes[reloj as usize] = Some(cuando);
    }
    fn quitar(&mut self, reloj: Reloj) {
        self.relojes[reloj as usize] = None;
    }
    fn paso_en(&mut self, paso: Paso, cuando: u64) {
        self.paso = paso;
        self.poner(Reloj::Paso, cuando);
    }
    fn suceso(&mut self, s: Suceso) {
        self.acciones.push(Accion::Suceso(s));
    }
    fn fallo(&mut self, texto: impl Into<String>) {
        self.suceso(Suceso::Fallo(texto.into()));
    }
    fn anunciar_papeles(&mut self) {
        self.acciones.push(Accion::Papeles { energia: self.energia, datos: self.datos, revision: self.revision });
    }

    /// El puerto se conectó con esos papeles. `vconn`: esta punta alimenta el
    /// cable. `rp`: lo que anuncia la fuente si se es sumidero.
    pub fn conectar(&mut self, energia: Energia, datos: Datos, vconn: bool, rp: Rp, ahora: u64) {
        let conf = self.conf.clone();
        let (mv_usuario, mw_usuario) = (self.mv_usuario, self.mw_usuario);
        *self = Motor::nuevo(conf);
        self.mv_usuario = mv_usuario;
        self.mw_usuario = mw_usuario;
        self.energia = energia;
        self.datos = datos;
        self.vconn = vconn;
        self.rp_socio = rp;
        self.anunciar_papeles();
        match energia {
            Energia::Fuente => {
                self.acciones.push(Accion::Rp(self.conf.rp_fuente));
                if vconn {
                    self.acciones.push(Accion::Vconn(true));
                }
                self.acciones.push(Accion::Vbus(true));
                self.fase = Fase::Negociando;
                self.paso_en(Paso::PrimerasCapacidades, ahora + plazos::FUENTE_LISTA);
            }
            Energia::Sumidero => self.esperar_capacidades(ahora),
        }
    }

    pub fn desconectar(&mut self) {
        if self.fase == Fase::Desconectado {
            return;
        }
        if self.energia == Energia::Fuente {
            self.acciones.push(Accion::Vbus(false));
        } else {
            self.acciones.push(Accion::DejarDeConsumir);
        }
        if self.vconn {
            self.acciones.push(Accion::Vconn(false));
        }
        let acciones = core::mem::take(&mut self.acciones);
        *self = Motor::nuevo(self.conf.clone());
        self.acciones = acciones;
    }

    /// Como sumidero, la Rp que se lee ahora. En PD 3 la de 3 A dice además que
    /// se puede empezar una secuencia.
    pub fn rp(&mut self, rp: Rp, ahora: u64) {
        self.rp_socio = rp;
        self.avanzar(ahora);
    }

    /// Cambió la presencia de VBUS.
    pub fn vbus(&mut self, presente: bool, ahora: u64) {
        if self.fase == Fase::Recuperando && self.energia == Energia::Sumidero {
            if !presente {
                self.vio_sin_vbus = true;
            } else if self.vio_sin_vbus {
                self.quitar(Reloj::Paso);
                self.esperar_capacidades(ahora);
            }
        }
    }

    // --- Envíos ---------------------------------------------------------------

    fn armar(&mut self, sop: Sop, tipo: u8, objetos: Vec<u32>, extendido: bool) -> Mensaje {
        let (energia, datos) = match sop {
            Sop::Sop => (self.energia == Energia::Fuente, self.datos == Datos::Anfitrion),
            _ => (false, false),
        };
        // Los cables de PD 2.0 solo entienden su revisión.
        let revision = self.revision;
        let cabecera = Cabecera::nueva(tipo, objetos.len(), 0, energia, datos, revision, extendido);
        Mensaje { sop, cabecera, objetos }
    }

    fn sacar(&mut self, mut m: Mensaje, tras: Tras, ahora: u64) {
        let id = self.ids[m.sop.indice()];
        m.cabecera.0 = m.cabecera.0 & !(7 << 9) | u16::from(id & 7) << 9;
        self.envio = Some(tras);
        self.poner(Reloj::Envio, ahora + plazos::ENVIO_PERDIDO);
        self.acciones.push(Accion::Transmitir(m));
    }

    fn mandar(&mut self, m: Mensaje, tras: Tras, ahora: u64) {
        if self.envio.is_some() {
            self.cola.push_back((m, tras));
        } else {
            self.sacar(m, tras, ahora);
        }
    }

    fn enviar_control(&mut self, tipo: u8, tras: Tras, ahora: u64) {
        let m = self.armar(Sop::Sop, tipo, Vec::new(), false);
        self.mandar(m, tras, ahora);
    }

    fn enviar_datos(&mut self, sop: Sop, tipo: u8, objetos: Vec<u32>, tras: Tras, ahora: u64) {
        let m = self.armar(sop, tipo, objetos, false);
        self.mandar(m, tras, ahora);
    }

    fn enviar_extendido(&mut self, tipo: u8, ext: CabeceraExtendida, datos: &[u8], tras: Tras, ahora: u64) {
        let m = self.armar(Sop::Sop, tipo, objetos_extendidos(ext, datos), true);
        self.mandar(m, tras, ahora);
    }

    /// Contesta que no sabe hacerlo (en PD 2.0, rechaza).
    fn no_soportado(&mut self, ahora: u64) {
        let tipo = if self.revision >= 2 { control::NOT_SUPPORTED } else { control::REJECT };
        self.enviar_control(tipo, Tras::Nada, ahora);
    }

    /// El hardware terminó el último envío: `bien` si llegó su GoodCRC.
    pub fn transmitido(&mut self, bien: bool, ahora: u64) {
        let Some(tras) = self.envio.take() else { return };
        self.quitar(Reloj::Envio);
        // El id avanza haya llegado o no: el siguiente es otro mensaje.
        let sop = match tras {
            Tras::Esperar(Espera::Vdm { sop, .. }, _) => sop,
            _ => Sop::Sop,
        };
        self.ids[sop.indice()] = (self.ids[sop.indice()] + 1) & 7;
        if !bien {
            self.sin_good_crc(tras, ahora);
        } else {
            self.cumplir(tras, ahora);
        }
        if self.envio.is_none()
            && let Some((m, t)) = self.cola.pop_front()
        {
            self.sacar(m, t, ahora);
        }
        self.avanzar(ahora);
    }

    fn sin_good_crc(&mut self, tras: Tras, ahora: u64) {
        match tras {
            Tras::CapacidadesDeFuente => {
                // Todavía no contesta, o no habla PD.
                self.ids[0] = 0;
                if self.cuenta_capacidades < plazos::CUENTA_CAPACIDADES {
                    self.poner(Reloj::Capacidades, ahora + plazos::REPETIR_CAPACIDADES);
                } else {
                    self.fase = Fase::SinPd;
                    self.suceso(Suceso::SinPd);
                }
            }
            Tras::Esperar(Espera::AceptaSuave, _) => self.reinicio_duro(ahora, "el reinicio suave no llegó"),
            // Un cable sin chip no contesta: no es un fallo.
            Tras::Esperar(Espera::Vdm { sop, .. }, _) if sop != Sop::Sop => {}
            _ => {
                self.cola.clear();
                self.reinicio_suave(ahora);
            }
        }
    }

    fn cumplir(&mut self, tras: Tras, ahora: u64) {
        match tras {
            Tras::Nada => {}
            Tras::Esperar(e, plazo) => {
                self.espera = Some(e);
                self.poner(Reloj::Respuesta, ahora + plazo);
            }
            Tras::CambiarDatos => self.cambiar_datos(),
            Tras::CederEnergia => self.ceder_energia(ahora),
            Tras::TomarEnergia => self.esperar_fuente_apagada(ahora),
            Tras::CambiarVconn => self.cambiar_vconn(ahora),
            Tras::FuenteTransicion => self.paso_en(Paso::AplicarTension, ahora + plazos::FUENTE_TRANSICION),
            Tras::ContratoDeFuente => self.contrato_de_fuente(ahora),
            Tras::CapacidadesDeFuente => {
                self.espera = Some(Espera::PeticionDelSumidero);
                self.poner(Reloj::Respuesta, ahora + plazos::RESPUESTA);
            }
        }
    }

    fn dejar_de_esperar(&mut self) -> Option<Espera> {
        self.quitar(Reloj::Respuesta);
        self.espera.take()
    }

    // --- Reinicios ------------------------------------------------------------

    fn limpiar_protocolo(&mut self) {
        self.ids = [0; 3];
        self.recibidos = [None; 3];
        self.envio = None;
        self.cola.clear();
        self.espera = None;
        self.trozos = None;
        self.turno = false;
        self.intenciones.clear();
        for r in 0..RELOJES {
            self.relojes[r] = None;
        }
        self.paso = Paso::Nada;
    }

    fn reinicio_suave(&mut self, ahora: u64) {
        self.limpiar_protocolo();
        self.fase = Fase::Negociando;
        self.enviar_control(control::SOFT_RESET, Tras::Esperar(Espera::AceptaSuave, plazos::RESPUESTA), ahora);
    }

    fn reinicio_duro(&mut self, ahora: u64, motivo: &str) {
        if self.reinicios >= plazos::CUENTA_REINICIOS_DUROS {
            self.limpiar_protocolo();
            self.fase = Fase::SinPd;
            self.fallo(format!("{}; ya van {} reinicios duros: se deja sin PD", motivo, self.reinicios));
            self.suceso(Suceso::SinPd);
            return;
        }
        self.reinicios += 1;
        self.fallo(format!("reinicio duro: {}", motivo));
        self.acciones.push(Accion::ReinicioDuro);
        self.tras_reinicio_duro(ahora);
    }

    /// Lo que pasa tras un reinicio duro, propio o del otro lado.
    fn tras_reinicio_duro(&mut self, ahora: u64) {
        self.limpiar_protocolo();
        self.epr = false;
        self.olvidar_modos();
        self.conocido.contrato = None;
        self.revision = 2;
        self.fase = Fase::Recuperando;
        let vconn = self.energia == Energia::Fuente;
        if self.vconn != vconn {
            self.vconn = vconn;
            self.acciones.push(Accion::Vconn(vconn));
        }
        self.datos = if self.energia == Energia::Fuente { Datos::Anfitrion } else { Datos::Dispositivo };
        self.anunciar_papeles();
        match self.energia {
            Energia::Fuente => self.paso_en(Paso::QuitarVbusPorReinicio, ahora + plazos::ANTES_DE_QUITAR_VBUS),
            Energia::Sumidero => {
                self.vio_sin_vbus = false;
                self.acciones.push(Accion::Consumir { mv: 5_000, ma: self.ma_sin_contrato() });
                self.paso_en(Paso::RegresoDeVbus, ahora + plazos::REGRESO_DE_VBUS);
            }
        }
        self.suceso(Suceso::Contrato);
    }

    pub fn reinicio_duro_recibido(&mut self, ahora: u64) {
        if self.fase == Fase::Desconectado {
            return;
        }
        self.fallo("el otro lado mandó un reinicio duro");
        self.tras_reinicio_duro(ahora);
    }

    // --- Entrada de mensajes --------------------------------------------------

    pub fn recibido(&mut self, m: &Mensaje, ahora: u64) {
        if self.fase == Fase::Desconectado || self.fase == Fase::Recuperando || m.es_control(control::GOOD_CRC) {
            return;
        }
        let s = m.sop.indice();
        if m.sop == Sop::Sop && m.es_control(control::SOFT_RESET) {
            self.limpiar_protocolo();
            self.fase = Fase::Negociando;
            self.recibidos[0] = Some(m.cabecera.id());
            let tras = match self.energia {
                Energia::Fuente => Tras::Nada,
                Energia::Sumidero => {
                    self.poner(Reloj::Capacidades, ahora + plazos::ESPERA_CAPACIDADES);
                    Tras::Nada
                }
            };
            self.enviar_control(control::ACCEPT, tras, ahora);
            if self.energia == Energia::Fuente {
                self.cuenta_capacidades = 0;
                self.paso_en(Paso::PrimerasCapacidades, ahora + plazos::ARRANQUE_TRAS_CANJE);
            }
            return;
        }
        // Un reenvío del otro lado porque se perdió nuestro GoodCRC.
        if self.recibidos[s] == Some(m.cabecera.id()) {
            return;
        }
        self.recibidos[s] = Some(m.cabecera.id());
        if m.sop == Sop::Sop && self.revision > m.cabecera.revision().max(1) {
            self.revision = m.cabecera.revision().max(1);
            self.anunciar_papeles();
        }
        if m.sop == Sop::Sop && self.fase != Fase::SinPd {
            self.conocido.revision = self.revision;
        }
        if m.cabecera.extendido() {
            self.recibido_extendido(m, ahora);
        } else if m.cabecera.cuantos() == 0 {
            self.recibido_control(m.cabecera.tipo(), ahora);
        } else {
            self.recibido_datos(m, ahora);
        }
        self.avanzar(ahora);
    }

    fn recibido_control(&mut self, tipo: u8, ahora: u64) {
        match tipo {
            control::ACCEPT => self.aceptado(ahora),
            control::REJECT => self.rechazado(ahora, "rechazado"),
            control::NOT_SUPPORTED => self.rechazado(ahora, "no soportado por el otro lado"),
            control::WAIT => self.aplazado(ahora),
            control::PS_RDY => self.ps_rdy(ahora),
            control::GET_SOURCE_CAP => {
                if self.conf.fuente.is_empty() {
                    self.no_soportado(ahora);
                } else if self.energia == Energia::Fuente {
                    self.mandar_capacidades(ahora);
                } else {
                    let pdos = self.conf.fuente.clone();
                    self.enviar_datos(Sop::Sop, datos::SOURCE_CAPABILITIES, pdos, Tras::Nada, ahora);
                }
            }
            control::GET_SINK_CAP => {
                let pdos = self.conf.perfil.capacidades(self.conf.doble_energia, self.conf.doble_datos);
                self.enviar_datos(Sop::Sop, datos::SINK_CAPABILITIES, pdos, Tras::Nada, ahora);
            }
            control::DR_SWAP => self.piden_canje_de_datos(ahora),
            control::PR_SWAP => self.piden_canje_de_energia(ahora),
            control::VCONN_SWAP => self.piden_canje_de_vconn(ahora),
            control::GET_STATUS => {
                // Siete bytes en cero: nada que informar.
                let ext = CabeceraExtendida::nueva(7, 0, false);
                self.enviar_extendido(extendido::STATUS, ext, &[0; 7], Tras::Nada, ahora);
            }
            control::GET_REVISION => {
                // Revisión 3.2, versión 1.1.
                self.enviar_datos(Sop::Sop, datos::REVISION, alloc::vec![0x3211_0000], Tras::Nada, ahora);
            }
            control::PING | control::GOTO_MIN => {}
            _ => self.no_soportado(ahora),
        }
    }

    fn recibido_datos(&mut self, m: &Mensaje, ahora: u64) {
        match m.cabecera.tipo() {
            datos::SOURCE_CAPABILITIES => {
                if self.epr {
                    self.reinicio_duro(ahora, "llegaron capacidades de SPR estando en EPR");
                } else {
                    self.capacidades_recibidas(m.objetos.clone(), ahora);
                }
            }
            datos::REQUEST => self.peticion_recibida(m.objetos.first().copied().unwrap_or(0), ahora),
            datos::VENDOR_DEFINED => self.vdm_recibido(m, ahora),
            datos::EPR_MODE => self.modo_epr_recibido(m.objetos.first().copied().unwrap_or(0), ahora),
            datos::ENTER_USB => self.enviar_control(control::REJECT, Tras::Nada, ahora),
            datos::ALERT => self.fallo(format!("alerta del otro lado: {:#010x}", m.objetos.first().copied().unwrap_or(0))),
            datos::BIST | datos::SINK_CAPABILITIES | datos::BATTERY_STATUS | datos::REVISION | datos::SOURCE_INFO => {}
            _ => self.no_soportado(ahora),
        }
    }

    /// Junta los trozos de un mensaje extendido y, entero, lo atiende.
    fn recibido_extendido(&mut self, m: &Mensaje, ahora: u64) {
        let tipo = m.cabecera.tipo();
        let Some((ext, bytes)) = m.trozo() else { return };
        if m.sop != Sop::Sop {
            return;
        }
        if ext.pide_trozo() {
            // Lo propio cabe siempre en un trozo: nadie tiene que pedir otro.
            return;
        }
        let largo = ext.largo().min(crate::mensaje::MAXIMO_EXTENDIDO);
        let mut juntos = match self.trozos.take() {
            Some((t, l, d)) if t == tipo && l == largo && ext.trozo() != 0 => d,
            _ if ext.trozo() == 0 => Vec::new(),
            _ => return,
        };
        juntos.extend_from_slice(&bytes);
        if juntos.len() < largo {
            let siguiente = ext.trozo() + 1;
            self.trozos = Some((tipo, largo, juntos));
            let pedido = CabeceraExtendida::nueva(0, siguiente, true);
            self.enviar_extendido(tipo, pedido, &[], Tras::Nada, ahora);
            return;
        }
        juntos.truncate(largo);
        match tipo {
            extendido::EPR_SOURCE_CAPABILITIES => {
                let pdos = juntos.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
                self.capacidades_recibidas(pdos, ahora);
            }
            extendido::EXTENDED_CONTROL => match juntos.first().copied() {
                Some(control_extendido::EPR_KEEP_ALIVE_ACK) => self.quitar(Reloj::Respuesta),
                Some(control_extendido::EPR_GET_SINK_CAP) => {
                    // Los de SPR; no se declaran PDO fijos de EPR.
                    let pdos = self.conf.perfil.capacidades(self.conf.doble_energia, self.conf.doble_datos);
                    let bytes: Vec<u8> = pdos.iter().flat_map(|p| p.to_le_bytes()).collect();
                    let ext = CabeceraExtendida::nueva(bytes.len(), 0, false);
                    self.enviar_extendido(extendido::EPR_SINK_CAPABILITIES, ext, &bytes, Tras::Nada, ahora);
                }
                _ => self.no_soportado(ahora),
            },
            extendido::STATUS | extendido::PPS_STATUS | extendido::SOURCE_CAPABILITIES_EXTENDED => {}
            _ => self.no_soportado(ahora),
        }
    }

    // --- Respuestas -----------------------------------------------------------

    fn aceptado(&mut self, ahora: u64) {
        let Some(e) = self.dejar_de_esperar() else {
            self.reinicio_suave(ahora);
            return;
        };
        match e {
            Espera::Aceptacion => {
                let plazo = if self.epr { plazos::TRANSICION_EPR } else { plazos::TRANSICION };
                self.espera = Some(Espera::PsRdy);
                self.poner(Reloj::Respuesta, ahora + plazo);
            }
            Espera::AceptaDatos => self.cambiar_datos(),
            Espera::AceptaEnergia => match self.energia {
                Energia::Fuente => self.ceder_energia(ahora),
                Energia::Sumidero => self.esperar_fuente_apagada(ahora),
            },
            Espera::AceptaVconn => self.cambiar_vconn(ahora),
            Espera::AceptaSuave => match self.energia {
                Energia::Fuente => {
                    self.cuenta_capacidades = 0;
                    self.mandar_capacidades(ahora);
                }
                Energia::Sumidero => self.esperar_capacidades(ahora),
            },
            Espera::AceptaUsb4 => {
                self.conocido.usb4 = true;
                self.suceso(Suceso::Usb4);
            }
            _ => self.reinicio_suave(ahora),
        }
    }

    fn rechazado(&mut self, ahora: u64, como: &str) {
        let Some(e) = self.dejar_de_esperar() else {
            // Una respuesta a algo que no la esperaba (un VDM de PD 3): nada.
            return;
        };
        match e {
            Espera::Aceptacion => {
                self.fallo(format!("la petición de energía fue: {}", como));
                if self.conocido.contrato.is_some() {
                    self.fase = Fase::Listo;
                } else {
                    self.esperar_capacidades(ahora);
                }
            }
            Espera::AceptaSuave => self.reinicio_duro(ahora, "el reinicio suave no fue aceptado"),
            Espera::Vdm { .. } => {}
            otro => self.fallo(format!("{:?}: {}", otro, como)),
        }
    }

    fn aplazado(&mut self, ahora: u64) {
        let Some(e) = self.dejar_de_esperar() else { return };
        let otra = match e {
            Espera::Aceptacion => {
                if self.conocido.contrato.is_some() {
                    self.fase = Fase::Listo;
                }
                Intencion::Renovar
            }
            Espera::AceptaDatos => Intencion::CanjeDatos,
            Espera::AceptaEnergia => Intencion::CanjeEnergia,
            Espera::AceptaVconn => Intencion::CanjeVconn,
            _ => return,
        };
        self.repeticiones += 1;
        if self.repeticiones <= 5 {
            self.intenciones.push_front(otra);
            self.poner(Reloj::Pausa, ahora + plazos::REPETIR_PETICION);
        } else {
            self.fallo("el otro lado sigue contestando «espere»: se abandona");
        }
    }

    // --- Relojes --------------------------------------------------------------

    pub fn tiempo(&mut self, ahora: u64) {
        for r in 0..RELOJES {
            if self.relojes[r].is_some_and(|t| t <= ahora) {
                self.relojes[r] = None;
                self.vencio(r, ahora);
            }
        }
        self.avanzar(ahora);
    }

    fn vencio(&mut self, r: usize, ahora: u64) {
        if r == Reloj::Respuesta as usize {
            self.sin_respuesta(ahora);
        } else if r == Reloj::Envio as usize {
            self.fallo("el controlador no avisó que el envío terminara");
            self.envio = Some(self.envio.unwrap_or(Tras::Nada));
            self.transmitido(false, ahora);
        } else if r == Reloj::Capacidades as usize {
            match self.energia {
                Energia::Fuente => self.mandar_capacidades(ahora),
                Energia::Sumidero => {
                    if self.reinicios < plazos::CUENTA_REINICIOS_DUROS {
                        self.reinicio_duro(ahora, "la fuente no mandó sus capacidades");
                    } else {
                        self.fase = Fase::SinPd;
                        self.suceso(Suceso::SinPd);
                    }
                }
            }
        } else if r == Reloj::Paso as usize {
            self.dar_paso(ahora);
        } else if r == Reloj::Renovar as usize {
            self.intenciones.push_back(Intencion::Renovar);
        } else if r == Reloj::Mantener as usize {
            self.intenciones.push_back(Intencion::Mantener);
        }
        // `Pausa` solo despierta: `avanzar` sigue con lo pendiente.
    }

    fn sin_respuesta(&mut self, ahora: u64) {
        let Some(e) = self.espera.take() else {
            if self.epr {
                self.reinicio_duro(ahora, "la fuente no contestó al mantenimiento de EPR");
            }
            return;
        };
        match e {
            Espera::PeticionDelSumidero => self.reinicio_duro(ahora, "el sumidero no pidió nada"),
            Espera::Aceptacion => self.reinicio_duro(ahora, "la fuente no contestó la petición"),
            Espera::PsRdy => self.reinicio_duro(ahora, "la fuente no llegó a la tensión pedida"),
            Espera::FuenteApagada => self.reinicio_duro(ahora, "la fuente anterior no se apagó en el canje"),
            Espera::FuenteEncendida => self.reinicio_duro(ahora, "la fuente nueva no se encendió en el canje"),
            Espera::VconnListo => self.reinicio_duro(ahora, "nadie tomó VCONN en el canje"),
            Espera::AceptaSuave => self.reinicio_duro(ahora, "nadie contestó el reinicio suave"),
            Espera::Vdm { sop, svid, orden } => self.vdm_sin_respuesta(sop, svid, orden),
            otro => self.fallo(format!("{:?}: sin respuesta", otro)),
        }
    }

    fn dar_paso(&mut self, ahora: u64) {
        match core::mem::replace(&mut self.paso, Paso::Nada) {
            Paso::Nada => {}
            Paso::AplicarTension => self.aplicar_tension(ahora),
            Paso::AnunciarListo => self.enviar_control(control::PS_RDY, Tras::ContratoDeFuente, ahora),
            Paso::QuitarVbusParaCanje => self.quitar_vbus_para_canje(ahora),
            Paso::AvisarApagada => {
                self.enviar_control(control::PS_RDY, Tras::Esperar(Espera::FuenteEncendida, plazos::ENCENDIDO_DE_LA_FUENTE), ahora);
            }
            Paso::AvisarEncendida => {
                self.enviar_control(control::PS_RDY, Tras::Nada, ahora);
                self.ids = [0; 3];
                self.cuenta_capacidades = 0;
                self.paso_en(Paso::PrimerasCapacidades, ahora + plazos::ARRANQUE_TRAS_CANJE);
            }
            Paso::PrimerasCapacidades => self.mandar_capacidades(ahora),
            Paso::QuitarVbusPorReinicio => {
                self.acciones.push(Accion::Vbus(false));
                self.paso_en(Paso::DevolverVbus, ahora + plazos::RECUPERAR_FUENTE);
            }
            Paso::DevolverVbus => {
                self.acciones.push(Accion::Vbus(true));
                self.fase = Fase::Negociando;
                self.cuenta_capacidades = 0;
                self.paso_en(Paso::PrimerasCapacidades, ahora + plazos::FUENTE_LISTA);
            }
            Paso::RegresoDeVbus => self.esperar_capacidades(ahora),
            Paso::ListoVconn => self.enviar_control(control::PS_RDY, Tras::Nada, ahora),
        }
    }

    // --- Intenciones ----------------------------------------------------------

    fn libre(&self) -> bool {
        self.fase == Fase::Listo
            && self.envio.is_none()
            && self.espera.is_none()
            && self.relojes[Reloj::Paso as usize].is_none()
            && self.relojes[Reloj::Pausa as usize].is_none()
            && self.trozos.is_none()
    }

    /// Empieza la siguiente intención si el puerto está libre.
    fn avanzar(&mut self, ahora: u64) {
        if !self.libre() {
            return;
        }
        let Some(&siguiente) = self.intenciones.front() else {
            if self.turno {
                self.turno = false;
                self.acciones.push(Accion::Rp(self.conf.rp_fuente));
            }
            return;
        };
        // En PD 3 manda la fuente: el sumidero espera a Rp de 3 A y la fuente
        // baja a 1,5 A y espera antes de empezar.
        if self.revision >= 2 {
            match self.energia {
                Energia::Sumidero if self.rp_socio != Rp::Amp30 && siguiente != Intencion::Mantener => return,
                Energia::Fuente if !self.turno => {
                    self.turno = true;
                    self.acciones.push(Accion::Rp(Rp::Amp15));
                    self.poner(Reloj::Pausa, ahora + plazos::ANTES_DE_EMPEZAR);
                    return;
                }
                _ => {}
            }
        }
        self.intenciones.pop_front();
        self.empezar(siguiente, ahora);
        if self.envio.is_none() && self.espera.is_none() {
            // No hizo nada (ya no corresponde): la siguiente.
            self.avanzar(ahora);
        }
    }

    fn empezar(&mut self, i: Intencion, ahora: u64) {
        match i {
            Intencion::CanjeDatos => {
                self.enviar_control(control::DR_SWAP, Tras::Esperar(Espera::AceptaDatos, plazos::RESPUESTA), ahora);
            }
            Intencion::CanjeEnergia => {
                self.enviar_control(control::PR_SWAP, Tras::Esperar(Espera::AceptaEnergia, plazos::RESPUESTA), ahora);
            }
            Intencion::CanjeVconn => {
                self.enviar_control(control::VCONN_SWAP, Tras::Esperar(Espera::AceptaVconn, plazos::RESPUESTA), ahora);
            }
            Intencion::CablePrimero
            | Intencion::Identidad
            | Intencion::Svids
            | Intencion::Modos(_)
            | Intencion::Entrar(..)
            | Intencion::Salir(..)
            | Intencion::EstadoDp
            | Intencion::ConfigurarDp
            | Intencion::Usb4 => self.empezar_alterno(i, ahora),
            Intencion::Epr => {
                let objeto = u32::from(modo_epr::ENTRAR) << 24 | u32::from(self.conf.perfil.pdp_w()) << 16;
                let tras = Tras::Esperar(Espera::EprReconocida, plazos::RESPUESTA);
                self.enviar_datos(Sop::Sop, datos::EPR_MODE, alloc::vec![objeto], tras, ahora);
            }
            Intencion::Renovar => self.pedir(ahora),
            Intencion::Mantener => {
                if self.epr {
                    let ext = CabeceraExtendida::nueva(2, 0, false);
                    let cuerpo = [control_extendido::EPR_KEEP_ALIVE, 0];
                    self.enviar_extendido(extendido::EXTENDED_CONTROL, ext, &cuerpo, Tras::Nada, ahora);
                    self.poner(Reloj::Respuesta, ahora + plazos::RESPUESTA * 2);
                    self.poner(Reloj::Mantener, ahora + plazos::MANTENER_EPR);
                }
            }
        }
    }

    fn modo_epr_recibido(&mut self, objeto: u32, ahora: u64) {
        let accion = (objeto >> 24) as u8;
        if self.energia == Energia::Fuente {
            // No se ofrece EPR como fuente.
            let no = u32::from(modo_epr::ENTRADA_FALLIDA) << 24;
            if accion == modo_epr::ENTRAR {
                self.enviar_datos(Sop::Sop, datos::EPR_MODE, alloc::vec![no], Tras::Nada, ahora);
            }
            return;
        }
        match (accion, self.espera) {
            (modo_epr::ENTRADA_RECONOCIDA, Some(Espera::EprReconocida)) => {
                self.espera = Some(Espera::EprLograda);
                self.poner(Reloj::Respuesta, ahora + plazos::ENTRADA_A_EPR);
            }
            (modo_epr::ENTRADA_LOGRADA, Some(Espera::EprLograda | Espera::EprReconocida)) => {
                self.dejar_de_esperar();
                // Sus capacidades de EPR llegan solas.
                self.epr = true;
                self.fase = Fase::Negociando;
                self.poner(Reloj::Capacidades, ahora + plazos::ESPERA_CAPACIDADES);
                self.poner(Reloj::Mantener, ahora + plazos::MANTENER_EPR);
            }
            (modo_epr::ENTRADA_FALLIDA, Some(_)) => {
                self.dejar_de_esperar();
                self.fallo(format!("la fuente no entró en EPR (motivo {})", (objeto >> 16) & 0xff));
            }
            (modo_epr::SALIR, _) => {
                self.epr = false;
                self.quitar(Reloj::Mantener);
                self.fase = Fase::Negociando;
                self.poner(Reloj::Capacidades, ahora + plazos::ESPERA_CAPACIDADES);
            }
            _ => {}
        }
    }

    // --- Lo que pide el usuario ----------------------------------------------

    fn querer(&mut self, i: Intencion, ahora: u64) -> Result<(), &'static str> {
        if self.fase != Fase::Listo {
            return Err("no hay un contrato PD: el otro lado no habla PD o todavía se negocia");
        }
        self.repeticiones = 0;
        self.intenciones.push_back(i);
        self.avanzar(ahora);
        Ok(())
    }

    pub fn pedir_datos(&mut self, datos: Datos, ahora: u64) -> Result<(), &'static str> {
        if datos == self.datos {
            return Ok(());
        }
        if !self.conf.doble_datos {
            return Err("el equipo no declara este puerto de doble papel de datos");
        }
        if !self.conocido.activos.is_empty() {
            return Err("hay un modo alterno activo: salga de él antes");
        }
        self.querer(Intencion::CanjeDatos, ahora)
    }

    pub fn pedir_energia(&mut self, energia: Energia, ahora: u64) -> Result<(), &'static str> {
        if energia == self.energia {
            return Ok(());
        }
        if !self.conf.doble_energia || self.conf.fuente.is_empty() {
            return Err("el equipo no declara este puerto de doble papel de energía");
        }
        let socio_doble = self.conocido.ofrecidos.first().is_some_and(|&p| p & bandera::DOBLE_ENERGIA != 0);
        if energia == Energia::Fuente && !socio_doble {
            return Err("el otro lado no admite cambiar el papel de energía");
        }
        self.querer(Intencion::CanjeEnergia, ahora)
    }

    pub fn pedir_vconn(&mut self, dar: bool, ahora: u64) -> Result<(), &'static str> {
        if dar == self.vconn {
            return Ok(());
        }
        self.querer(Intencion::CanjeVconn, ahora)
    }

    /// Pone un tope de tensión a lo que se pide (0 lo quita) y vuelve a pedir.
    pub fn renegociar(&mut self, mv_maximo: u32, ahora: u64) -> Result<(), &'static str> {
        if self.energia != Energia::Sumidero {
            return Err("solo se renegocia como sumidero");
        }
        self.mv_usuario = mv_maximo;
        self.querer(Intencion::Renovar, ahora)
    }

    /// Vuelve a pedir energía sin pasar de `mw_maximo` (0 = sin tope propio).
    pub fn limitar_potencia(&mut self, mw_maximo: u32, ahora: u64) -> Result<(), &'static str> {
        if self.energia != Energia::Sumidero {
            return Err("solo se renegocia como sumidero");
        }
        self.mw_usuario = mw_maximo;
        self.querer(Intencion::Renovar, ahora)
    }

    pub fn reiniciar(&mut self, duro: bool, ahora: u64) -> Result<(), &'static str> {
        if !self.conectado() {
            return Err("no hay nada conectado");
        }
        if duro {
            self.reinicios = 0;
            self.reinicio_duro(ahora, "lo pidió el usuario");
            Ok(())
        } else {
            self.reinicio_suave(ahora);
            Ok(())
        }
    }

    /// El primer PDO que ofreció la fuente lleva esa bandera.
    fn ofrece(&self, bit: u32) -> bool {
        matches!(self.conocido.ofrecidos.first().map(|&p| (Pdo::leer(p), p)), Some((Pdo::Fija { .. }, p)) if p & bit != 0)
    }
}
