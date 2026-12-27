//! Servicio `politica-energia`: la política de energía de Nuvarok, en modo
//! usuario. Elige el perfil de frecuencia, decide qué hacer con los botones,
//! la tapa y la inactividad, y atiende a sus clientes por canales. El núcleo
//! solo ofrece los mecanismos (`EnergiaFrecuencia`, `EnergiaSuspender`,
//! `EnergiaApagar`, `EnergiaReiniciar`, eventos de energía). Todo valor lo
//! elige el usuario; lo no elegido es lo de una máquina Linux normal
//! (`Config::POR_OMISION`).
//!
//! Un solo hilo: espera a la vez el evento de energía, cada canal de cliente
//! y cada inhibición (`ObjetoEsperarVarios`), con el plazo de inactividad
//! como límite de la espera. No escribe en la consola salvo si no puede
//! arrancar o si el núcleo rechaza algo que no le pidió un cliente (las
//! respuestas a los clientes ya llevan su error).
//!
//! Declaración: `docs/declaraciones/politica-energia.md`.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::vec::Vec;

use biblioteca as nv;
use nv::canal::Peticion;
use nv::interfaz::{
    ElementoEspera, PLAZO_INFINITO, Suspension, TipoObjeto, evento_energia, papel, senales, valor_acpi,
};
use nv::tiempo::{Duracion, Instante};
use nv::{Canal, Error, Evento, Inicio, Manija, Recurso, eprintln};

use politica_energia::protocolo::{
    self, Aviso, Config, Estado, Vivo, accion, aviso, clave, entrega, inhibe, numero_error,
    orden, origen,
};

nv::programa!(principal);

/// Clientes a la vez (con el evento y las inhibiciones, caben en una espera de 64).
const MAX_CLIENTES: usize = 15;
/// Inhibiciones vivas a la vez.
const MAX_INHIBICIONES: usize = 48;
/// Suscritos a los avisos a la vez.
const MAX_SUSCRIPTORES: usize = 32;
/// Mensajes de un mismo cliente que se atienden seguidos antes de mirar lo demás.
const PETICIONES_POR_VUELTA: usize = 16;
/// Pausa tras un error inesperado de la espera, para no girar sin parar.
const PAUSA_TRAS_ERROR: Duracion = Duracion::desde_ms(100);

/// Rutas donde suele estar el método `_LID` de la tapa (ACPI 6, 9.5).
const RUTAS_TAPA: [&str; 6] = [
    "\\_SB.LID0._LID",
    "\\_SB.LID._LID",
    "\\_SB.LID_._LID",
    "\\_SB.PCI0.LPCB.LID0._LID",
    "\\_SB.PCI0.LPC0.LID0._LID",
    "\\_SB.PCI0.SBRG.LID0._LID",
];

struct Inhibicion {
    id: u64,
    que: u32,
    extremo: Manija,
}

struct Servicio {
    energia: Recurso,
    acpi: Option<Recurso>,
    evento: Option<Evento>,
    config: Config,
    vivo: Vivo,
    clientes: Vec<Canal>,
    inhibiciones: Vec<Inhibicion>,
    suscriptores: Vec<nv::canal::Buzon>,
    siguiente_inhibicion: u64,
    ultima_actividad: Instante,
    /// Ya se actuó por inactividad en este período sin actividad.
    actuo_por_inactividad: bool,
    /// Conexión con el servicio `hibernar` (`orden::HIBERNADOR`).
    hibernador: Option<hibernar::Cliente>,
}

fn principal(mut inicio: Inicio) -> i64 {
    let control = inicio
        .tomar_papel(papel::CANAL, Some(entrega::CONTROL))
        .filter(|m| m.tipo == Some(TipoObjeto::Canal))
        .map(|m| Canal::desde_manija(m.manija));
    let energia = inicio
        .tomar_papel(papel::RECURSO, Some(entrega::ENERGIA))
        .filter(|m| m.tipo == Some(TipoObjeto::Recurso))
        .map(|m| Recurso::desde_manija(m.manija));
    let acpi = inicio
        .tomar_papel(papel::RECURSO, Some(entrega::ACPI))
        .filter(|m| m.tipo == Some(TipoObjeto::Recurso))
        .map(|m| Recurso::desde_manija(m.manija));
    let (Some(control), Some(energia)) = (control, energia) else {
        eprintln!(
            "politica-energia: no arranca: faltan el canal de control (papel::CANAL «{}») o el recurso de energía (papel::RECURSO «{}»)",
            entrega::CONTROL,
            entrega::ENERGIA
        );
        return -(Error::NoEncontrado as i64);
    };

    let mut servicio = Servicio {
        energia,
        acpi,
        evento: None,
        config: Config::POR_OMISION,
        vivo: Vivo::default(),
        clientes: Vec::new(),
        inhibiciones: Vec::new(),
        suscriptores: Vec::new(),
        siguiente_inhibicion: 1,
        ultima_actividad: Instante::ahora(),
        actuo_por_inactividad: false,
        hibernador: None,
    };
    servicio.clientes.push(control);
    match servicio.energia.evento_energia() {
        Ok(evento) => servicio.evento = Some(evento),
        Err(e) => eprintln!(
            "politica-energia: no recibe los eventos de energía (EnergiaEventosObtener: {} ({:?})); los botones y la tapa quedan con lo que haga el núcleo",
            e.nombre(),
            e
        ),
    }
    // ASPM: si el usuario no eligió, los enlaces quedan como los dejó el
    // firmware y no se pide nada al núcleo.
    if servicio.config.aspm != protocolo::aspm::FIRMWARE
        && let Err(e) = servicio.aplicar_aspm()
    {
        eprintln!("politica-energia: no se pudo aplicar el ahorro de los enlaces PCIe: {} ({:?})", e.nombre(), e);
    }
    if let Err(e) = servicio.aplicar_politica() {
        if e != Error::NoSoportado {
            eprintln!(
                "politica-energia: el núcleo rechazó el perfil inicial «{}»: {} ({:?})",
                protocolo::perfil::nombre(servicio.config.perfil),
                e.nombre(),
                e
            );
        }
    }
    servicio.atender()
}

impl Servicio {
    /// El ciclo del servicio. No vuelve.
    fn atender(&mut self) -> ! {
        let mut elementos: Vec<ElementoEspera> = Vec::new();
        loop {
            let plazo = self.plazo_inactividad();
            if let Some(p) = plazo
                && p.vencido()
            {
                self.actuar_por_inactividad();
                continue;
            }

            elementos.clear();
            if let Some(evento) = &self.evento {
                elementos.push(elemento(evento, senales::ENERGIA));
            }
            let primer_cliente = elementos.len();
            for canal in &self.clientes {
                elementos.push(elemento(canal, senales::LEGIBLE | senales::PAR_CERRADO));
            }
            let primera_inhibicion = elementos.len();
            for inhibicion in &self.inhibiciones {
                elementos.push(elemento(&inhibicion.extremo, senales::PAR_CERRADO));
            }

            let fin_inhibiciones = elementos.len();
            // Al final: solo despiertan la espera; los índices de arriba no cambian.
            for s in &mut self.suscriptores {
                if s.vaciar().is_ok() && s.pendiente() {
                    elementos.push(elemento(&s.canal, senales::ESCRIBIBLE | senales::PAR_CERRADO));
                }
            }
            let limite = plazo.map_or(PLAZO_INFINITO, Instante::plazo);
            let resultado = if elementos.is_empty() {
                nv::llamada::dormir(limite)
            } else {
                nv::llamada::objeto_esperar_varios(&mut elementos, limite).map(|_| ())
            };
            match resultado {
                Ok(()) | Err(Error::PlazoVencido) | Err(Error::Interrumpido) => {}
                Err(e) => {
                    eprintln!("politica-energia: la espera falló: {} ({:?})", e.nombre(), e);
                    let _ = nv::llamada::dormir(nv::tiempo::plazo_en(PAUSA_TRAS_ERROR));
                    continue;
                }
            }

            if self.evento.is_some() && elementos[0].observadas & senales::ENERGIA != 0 {
                self.leer_eventos();
            }

            // Clientes: de atrás hacia adelante, para quitar sin correr índices.
            let cantidad_clientes = primera_inhibicion - primer_cliente;
            for i in (0..cantidad_clientes).rev() {
                let observadas = elementos[primer_cliente + i].observadas;
                if observadas & (senales::LEGIBLE | senales::PAR_CERRADO) != 0 && i < self.clientes.len() {
                    self.atender_cliente(i);
                }
            }

            // Inhibiciones cuyo otro extremo se cerró.
            let cantidad_inhibiciones = fin_inhibiciones - primera_inhibicion;
            let mut quitar: Vec<u64> = Vec::new();
            for i in 0..cantidad_inhibiciones.min(self.inhibiciones.len()) {
                if elementos[primera_inhibicion + i].observadas & senales::PAR_CERRADO != 0 {
                    quitar.push(self.inhibiciones[i].id);
                }
            }
            if !quitar.is_empty() {
                self.inhibiciones.retain(|inh| !quitar.contains(&inh.id));
            }
        }
    }

    // --- Frecuencia ---------------------------------------------------------------------

    /// Pide al núcleo la política de la configuración actual y anota el resultado.
    fn aplicar_politica(&mut self) -> Result<(), Error> {
        let politica = self.config.politica();
        let resultado = self.energia.frecuencia(&politica);
        self.vivo.politica_modo = u64::from(politica.modo);
        self.vivo.politica_valor = u64::from(politica.valor);
        self.vivo.politica_preferencia = u64::from(politica.preferencia);
        self.vivo.politica_error = numero_error(resultado);
        resultado
    }

    /// Pide al núcleo la política de ASPM de la configuración y anota el
    /// resultado. `Hardware` (algún enlace quedó distinto) cuenta como hecho:
    /// el registro del núcleo dice cuál.
    fn aplicar_aspm(&mut self) -> Result<(), Error> {
        let resultado = self.energia.aspm(self.config.aspm as u32, &mut []);
        let r = match resultado {
            Ok(enlaces) => {
                self.vivo.aspm_enlaces = enlaces as u64;
                Ok(())
            }
            Err(e) => Err(e),
        };
        self.vivo.aspm_error = numero_error(r);
        match r {
            Err(Error::Hardware) => Ok(()),
            otro => otro,
        }
    }

    /// Cambia una clave. Si toca la frecuencia, la aplica; si el núcleo la
    /// rechaza, la configuración vuelve a como estaba y se reaplica.
    fn fijar(&mut self, clave_pedida: u32, valor: u64) -> Result<(), Error> {
        let anterior = self.config;
        self.config.fijar(clave_pedida, valor)?;
        let toca_frecuencia = matches!(
            clave_pedida,
            clave::PERFIL | clave::PREFERENCIA | clave::FRECUENCIA_FIJA
        );
        if toca_frecuencia && !misma_politica(&self.config, &anterior) {
            if let Err(e) = self.aplicar_politica() {
                self.config = anterior;
                let _ = self.aplicar_politica();
                return Err(e);
            }
        }
        if clave_pedida == clave::ASPM && valor != anterior.aspm {
            if let Err(e) = self.aplicar_aspm() {
                self.config = anterior;
                let _ = self.aplicar_aspm();
                return Err(e);
            }
        }
        if clave_pedida == clave::PERFIL && valor != anterior.perfil {
            self.avisar(aviso::PERFIL, origen::PEDIDO, valor);
        }
        if matches!(clave_pedida, clave::ACCION_INACTIVIDAD | clave::PLAZO_INACTIVIDAD_MS) {
            // Un plazo nuevo vale para el período sin actividad en curso.
            self.actuo_por_inactividad = false;
        }
        Ok(())
    }

    // --- Eventos del núcleo -------------------------------------------------------------

    /// Lee los eventos de energía y actúa según la configuración. El núcleo
    /// cuenta como conformidad con una suspensión avisada la lectura que sigue
    /// a la que trajo `SUSPENDIENDO`; el servicio no tiene aparato que dejar
    /// quieto, así que esa segunda lectura se hace enseguida (la señal ya se
    /// limpió con la primera y no volvería a despertar el ciclo).
    fn leer_eventos(&mut self) {
        loop {
            let mascara = self.leer_eventos_una_vez();
            if mascara & evento_energia::SUSPENDIENDO == 0 {
                return;
            }
        }
    }

    /// Una lectura de `EnergiaEventos` y lo que pide; devuelve la máscara
    /// leída (0 si la lectura falló).
    fn leer_eventos_una_vez(&mut self) -> u32 {
        let mascara = match self.energia.eventos_energia() {
            Ok(m) => m,
            Err(e) => {
                // Sin poder leerlos, la señal quedaría puesta y el ciclo
                // giraría sin parar: se deja de escuchar. Al cerrarse el
                // evento, el núcleo vuelve a atender solo el botón de
                // encendido (apagado en orden).
                eprintln!(
                    "politica-energia: EnergiaEventos falló: {} ({:?}); deja de escuchar los eventos de energía",
                    e.nombre(),
                    e
                );
                self.evento = None;
                return 0;
            }
        };
        self.vivo.lecturas_eventos = self.vivo.lecturas_eventos.saturating_add(1);
        self.vivo.eventos_recibidos |= u64::from(mascara);
        if mascara & evento_energia::REANUDADO != 0 {
            self.actividad();
            self.avisar(aviso::REANUDADO, origen::PEDIDO, 0);
        }
        // Lo que pide el anfitrión de una máquina virtual: no es un botón, así
        // que no lo detiene una inhibición de los botones.
        if mascara & evento_energia::APAGADO_PEDIDO != 0 {
            let _ = self.ejecutar(accion::APAGAR, origen::ANFITRION, true);
        }
        if mascara & evento_energia::REINICIO_PEDIDO != 0 {
            let _ = self.ejecutar(accion::REINICIAR, origen::ANFITRION, true);
        }
        let botones_inhibidos = self.inhibido(inhibe::BOTONES);
        if botones_inhibidos {
            return mascara;
        }
        let respetar_botones = self.config.botones_ignoran_inhibiciones == 0;
        if mascara & evento_energia::BOTON_ENCENDIDO != 0 {
            let _ = self.ejecutar(self.config.accion_boton_encendido, origen::BOTON_ENCENDIDO, respetar_botones);
        }
        if mascara & evento_energia::BOTON_REPOSO != 0 {
            let _ = self.ejecutar(self.config.accion_boton_reposo, origen::BOTON_REPOSO, respetar_botones);
        }
        if mascara & evento_energia::TAPA != 0 && self.tapa_cerrada() == Some(true) {
            let respetar = self.config.tapa_ignora_inhibiciones == 0;
            let _ = self.ejecutar(self.config.accion_tapa, origen::TAPA, respetar);
        }
        mascara
    }

    /// `Some(true)` si la tapa está cerrada según `_LID`; `None` si no se
    /// puede saber (sin recurso de ACPI o sin tapa): entonces no se actúa,
    /// porque el evento de la tapa no dice si se abrió o se cerró.
    fn tapa_cerrada(&self) -> Option<bool> {
        let acpi = self.acpi.as_ref()?;
        for ruta in RUTAS_TAPA {
            if let Ok(valor) = acpi.acpi_evaluar(ruta, None)
                && valor.len() >= 12
                && u32::from_le_bytes([valor[0], valor[1], valor[2], valor[3]]) == valor_acpi::ENTERO
            {
                let mut entero = [0u8; 8];
                entero.copy_from_slice(&valor[4..12]);
                return Some(u64::from_le_bytes(entero) == 0);
            }
        }
        None
    }

    // --- Inactividad e inhibiciones -----------------------------------------------------

    fn actividad(&mut self) {
        self.ultima_actividad = Instante::ahora();
        self.actuo_por_inactividad = false;
    }

    fn inhibido(&self, que: u32) -> bool {
        self.inhibiciones.iter().any(|i| i.que & que != 0)
    }

    /// Cuándo toca actuar por inactividad, si toca.
    fn plazo_inactividad(&self) -> Option<Instante> {
        if self.config.accion_inactividad == accion::NINGUNA
            || self.actuo_por_inactividad
            || self.inhibido(inhibe::INACTIVIDAD)
        {
            return None;
        }
        Some(self.ultima_actividad.mas(Duracion::desde_ms(self.config.plazo_inactividad_ms)))
    }

    fn actuar_por_inactividad(&mut self) {
        self.actuo_por_inactividad = true;
        self.vivo.veces_inactivo = self.vivo.veces_inactivo.saturating_add(1);
        let _ = self.ejecutar(self.config.accion_inactividad, origen::INACTIVIDAD, true);
    }

    // --- Acciones ------------------------------------------------------------------------

    /// Ejecuta una acción. Con `respetar`, una inhibición de lo que hace la
    /// acción la impide (`Ocupado`). Anota la acción y su resultado.
    ///
    /// Zona protegida `ejecutar` (ver la declaración `politica-energia`): lo
    /// único del servicio que apaga, reinicia o suspende la máquina.
    fn ejecutar(&mut self, que: u64, de_donde: u32, respetar: bool) -> Result<(), Error> {
        if que > accion::ULTIMA {
            return Err(Error::ArgumentoInvalido);
        }
        if que == accion::NINGUNA {
            return Ok(());
        }
        let impide = match que {
            accion::APAGAR | accion::REINICIAR => inhibe::APAGAR,
            accion::SUSPENDER => inhibe::SUSPENDER,
            _ => 0,
        };
        let resultado = if respetar && impide != 0 && self.inhibido(impide) {
            Err(Error::Ocupado)
        } else {
            match que {
                accion::BLOQUEAR => {
                    self.avisar(aviso::BLOQUEAR, de_donde, 0);
                    Ok(())
                }
                accion::APAGAR => {
                    self.avisar(aviso::ACCION, de_donde, que);
                    Err(self.energia.apagar())
                }
                accion::REINICIAR => {
                    self.avisar(aviso::ACCION, de_donde, que);
                    Err(self.energia.reiniciar())
                }
                _ if self.config.estado_suspension == 4 && self.hibernador.is_some() => {
                    // Hibernar: el servicio `hibernar` responde al aceptar y
                    // hiberna después; este ciclo sigue y da su conformidad
                    // al aviso `SUSPENDIENDO` en su siguiente lectura de
                    // eventos.
                    self.avisar(aviso::ACCION, de_donde, que);
                    let resultado = match &self.hibernador {
                        Some(h) => h.hibernar(),
                        None => Err(Error::NoEncontrado),
                    };
                    self.actividad();
                    resultado
                }
                _ => {
                    self.avisar(aviso::ACCION, de_donde, que);
                    let peticion = Suspension {
                        estado: self.config.estado_suspension as u32,
                        despertar_segundos: self.config.despertar_segundos as u32,
                    };
                    let resultado = self.energia.suspender(&peticion);
                    // Despierto (o sin haber dormido): cuenta como actividad.
                    self.actividad();
                    resultado
                }
            }
        };
        self.vivo.acciones = self.vivo.acciones.saturating_add(1);
        self.vivo.ultima_accion = que;
        self.vivo.ultimo_origen = u64::from(de_donde);
        self.vivo.ultimo_resultado = numero_error(resultado);
        if let Err(e) = resultado
            && de_donde != origen::PEDIDO
            && e != Error::Ocupado
        {
            eprintln!(
                "politica-energia: «{}» por {} falló: {} ({:?})",
                accion::nombre(que),
                origen::nombre(de_donde),
                e.nombre(),
                e
            );
        }
        resultado
    }

    /// Envía un aviso a cada suscrito; quita a los que cerraron su canal.
    fn avisar(&mut self, tipo: u32, de_donde: u32, dato: u64) {
        let bytes = Aviso { tipo, origen: de_donde, dato, instante: Instante::ahora().como_ns() }.a_bytes();
        let mut perdidos = 0u64;
        self.suscriptores.retain_mut(|canal| match canal.enviar(&bytes) {
            Ok(()) => true,
            Err(Error::ParCerrado) => false,
            Err(_) => {
                perdidos += 1;
                true
            }
        });
        self.vivo.avisos_perdidos = self.vivo.avisos_perdidos.saturating_add(perdidos);
    }

    // --- Clientes ------------------------------------------------------------------------

    /// Atiende las peticiones pendientes del cliente `i`; lo quita si cerró su canal.
    fn atender_cliente(&mut self, i: usize) {
        for _ in 0..PETICIONES_POR_VUELTA {
            let peticion = match self.clientes[i].leer_peticion() {
                Ok(p) => p,
                Err(Error::DebeEsperar) => return,
                Err(Error::ParCerrado) => {
                    self.clientes.swap_remove(i);
                    return;
                }
                Err(_) => {
                    // Un mensaje que no es una petición (sin identificador) se descarta.
                    continue;
                }
            };
            let id = peticion.id;
            let (resultado, extra) = self.resolver(peticion);
            let respuesta = protocolo::respuesta(resultado, &extra);
            if let Err(Error::ParCerrado) = self.clientes[i].responder(id, &respuesta) {
                self.clientes.swap_remove(i);
                return;
            }
        }
    }

    /// Resuelve una petición: el resultado y los bytes extra de la respuesta.
    fn resolver(&mut self, peticion: Peticion) -> (Result<u64, Error>, Vec<u8>) {
        let Some((orden_pedida, a, b)) = protocolo::leer_peticion(&peticion.datos) else {
            return (Err(Error::FormatoInvalido), Vec::new());
        };
        let mut manijas = peticion.manijas;
        let con_manija = matches!(orden_pedida, orden::INHIBIR | orden::SUSCRIBIR | orden::CONECTAR | orden::HIBERNADOR);
        if con_manija != (manijas.len() == 1) {
            return (Err(Error::ArgumentoInvalido), Vec::new());
        }
        let resultado = match orden_pedida {
            orden::ESTADO => {
                let mut extra = Vec::with_capacity(Estado::BYTES);
                self.estado().escribir(&mut extra);
                return (Ok(0), extra);
            }
            orden::FIJAR => self.fijar(a, b).map(|()| 0),
            orden::LEER => self.config.valor(a).ok_or(Error::NoEncontrado),
            orden::ACTIVIDAD => {
                self.actividad();
                Ok(0)
            }
            orden::ACCION => match b {
                0 | 1 => self.ejecutar(u64::from(a), origen::PEDIDO, b == 0).map(|()| 0),
                _ => Err(Error::ArgumentoInvalido),
            },
            orden::INHIBIR => {
                let recibida = manijas.remove(0);
                if a == 0 || a & !inhibe::TODO != 0 {
                    Err(Error::ArgumentoInvalido)
                } else if !matches!(recibida.tipo, Some(TipoObjeto::ParEventos) | Some(TipoObjeto::Canal)) {
                    // Solo estos avisan con `PAR_CERRADO` cuando el otro extremo se cierra.
                    Err(Error::TipoIncorrecto)
                } else if self.inhibiciones.len() >= MAX_INHIBICIONES {
                    Err(Error::SinRecursos)
                } else {
                    let id = self.siguiente_inhibicion;
                    self.siguiente_inhibicion += 1;
                    self.inhibiciones.push(Inhibicion { id, que: a, extremo: recibida.manija });
                    Ok(id)
                }
            }
            orden::HIBERNADOR => {
                let recibida = manijas.remove(0);
                if recibida.tipo != Some(TipoObjeto::Canal) {
                    Err(Error::TipoIncorrecto)
                } else {
                    self.hibernador = Some(hibernar::Cliente::nuevo(Canal::desde_manija(recibida.manija)));
                    Ok(0)
                }
            }
            orden::SUSCRIBIR | orden::CONECTAR => {
                let recibida = manijas.remove(0);
                if recibida.tipo != Some(TipoObjeto::Canal) {
                    Err(Error::TipoIncorrecto)
                } else {
                    let canal = Canal::desde_manija(recibida.manija);
                    if orden_pedida == orden::SUSCRIBIR {
                        if self.suscriptores.len() >= MAX_SUSCRIPTORES {
                            Err(Error::SinRecursos)
                        } else {
                            self.suscriptores.push(nv::canal::Buzon::nuevo(canal));
                            Ok(0)
                        }
                    } else if self.clientes.len() >= MAX_CLIENTES {
                        Err(Error::SinRecursos)
                    } else {
                        // Se agrega al final: el recorrido de clientes de esta
                        // vuelta va de atrás hacia adelante sobre los que ya había.
                        self.clientes.push(canal);
                        Ok(0)
                    }
                }
            }
            _ => Err(Error::NoSoportado),
        };
        (resultado, Vec::new())
    }

    /// Configuración y estado actuales.
    fn estado(&self) -> Estado {
        let mut vivo = self.vivo;
        vivo.inhibiciones = self.inhibiciones.iter().fold(0u64, |m, i| m | u64::from(i.que));
        vivo.cantidad_inhibiciones = self.inhibiciones.len() as u64;
        vivo.clientes = self.clientes.len() as u64;
        vivo.suscriptores = self.suscriptores.len() as u64;
        vivo.escucha_eventos = u64::from(self.evento.is_some());
        vivo.ms_desde_actividad = self.ultima_actividad.transcurrido().como_ms();
        Estado { config: self.config, vivo }
    }
}

fn elemento(manija: &Manija, senales_pedidas: u32) -> ElementoEspera {
    ElementoEspera { manija: manija.en_bruto(), senales: senales_pedidas, observadas: 0, _relleno: 0 }
}

/// `true` si las dos configuraciones piden la misma política de frecuencia.
fn misma_politica(a: &Config, b: &Config) -> bool {
    let (x, y) = (a.politica(), b.politica());
    (x.modo, x.valor, x.preferencia) == (y.modo, y.valor, y.preferencia)
}
