//! El hardware de las ranuras: puertos PCIe con conexión en caliente (Slot
//! Capabilities, Control y Status; PCIe Base 6.7) y ranuras que maneja el
//! firmware con métodos de ACPI (`_STA`, `_EJ0`, `_OST`).
//!
//! Aquí solo está cómo se lee y se manda cada ranura; qué se hace con lo que
//! aparece o se va lo decide `caliente`, que es el único que lo llama, con la
//! topología tomada y en un hilo (todo esto duerme).
//!
//! En los registros de un puerto solo se escribe si el firmware cedió su
//! control por `_OSC` (bit 0). Sin él, la ranura se observa: el firmware la
//! está manejando y limpiarle un estado le haría perder un evento.

use alloc::format;
use alloc::string::String;

use comun::llamadas::{InfoRanura, capacidad_ranura, clase_ranura, estado_ranura};

use super::pci::{Direccion, Funcion, pcie};
use crate::acpi::aml::{self, Valor};
use crate::tareas::espera::dormir_ns;

/// Registros y bits de la ranura en la capacidad PCIe.
pub(super) mod reg_ranura {
    /// Capacidades PCIe: ranura implementada.
    pub const RANURA_IMPLEMENTADA: u16 = 1 << 8;
    /// Capacidades del enlace: informa si la capa de enlace está activa.
    pub const INFORMA_ENLACE: u32 = 1 << 20;
    /// Estado del enlace: entrenando, reloj común, capa de enlace activa.
    pub const ENTRENANDO: u16 = 1 << 11;
    pub const RELOJ_COMUN: u16 = 1 << 12;
    pub const ENLACE_ACTIVO: u16 = 1 << 13;

    pub const CAPACIDADES: u16 = 0x14;
    pub const BOTON: u32 = 1 << 0;
    pub const CONTROL_ENERGIA: u32 = 1 << 1;
    pub const SENSOR_SEGURO: u32 = 1 << 2;
    pub const INDICADOR_ATENCION: u32 = 1 << 3;
    pub const INDICADOR_ENERGIA: u32 = 1 << 4;
    pub const SORPRESA: u32 = 1 << 5;
    pub const EN_CALIENTE: u32 = 1 << 6;
    pub const INTERBLOQUEO: u32 = 1 << 17;
    /// No avisa cuando termina un comando.
    pub const SIN_COMPLETADO: u32 = 1 << 18;

    pub const CONTROL: u16 = 0x18;
    pub const AVISAR_BOTON: u16 = 1 << 0;
    pub const AVISAR_FALLA: u16 = 1 << 1;
    pub const AVISAR_SEGURO: u16 = 1 << 2;
    pub const AVISAR_PRESENCIA: u16 = 1 << 3;
    pub const AVISAR_COMPLETADO: u16 = 1 << 4;
    pub const INTERRUPCION: u16 = 1 << 5;
    pub const ATENCION: u16 = 0b11 << 6;
    pub const ENERGIA: u16 = 0b11 << 8;
    pub const ENERGIA_APAGADA: u16 = 1 << 10;
    /// Escribir 1 cambia el interbloqueo de estado; siempre lee 0.
    pub const MOVER_INTERBLOQUEO: u16 = 1 << 11;
    pub const AVISAR_ENLACE: u16 = 1 << 12;
    pub const AVISOS: u16 =
        AVISAR_BOTON | AVISAR_FALLA | AVISAR_SEGURO | AVISAR_PRESENCIA | AVISAR_COMPLETADO | INTERRUPCION | AVISAR_ENLACE;

    pub const ESTADO: u16 = 0x1A;
    pub const PULSADO: u16 = 1 << 0;
    pub const FALLA: u16 = 1 << 1;
    pub const CAMBIO_SEGURO: u16 = 1 << 2;
    pub const CAMBIO_PRESENCIA: u16 = 1 << 3;
    pub const COMPLETADO: u16 = 1 << 4;
    pub const SEGURO_ABIERTO: u16 = 1 << 5;
    pub const HAY_TARJETA: u16 = 1 << 6;
    pub const INTERBLOQUEADA: u16 = 1 << 7;
    pub const CAMBIO_ENLACE: u16 = 1 << 8;
    /// Los que se limpian escribiendo 1, sin el de comando completado.
    pub const EVENTOS: u16 = PULSADO | FALLA | CAMBIO_SEGURO | CAMBIO_PRESENCIA | CAMBIO_ENLACE;
}

/// Registros de la contención en el puerto de bajada (DPC).
mod dpc {
    pub const CONTROL: u16 = 0x06;
    /// Se dispara con un error fatal (y, con 2, también no fatal).
    pub const DISPARO: u16 = 0b11;
    pub const CON_FATALES: u16 = 0b01;
    pub const INTERRUPCION: u16 = 1 << 3;
    pub const ESTADO: u16 = 0x08;
    pub const DISPARADO: u16 = 1 << 0;
    pub const RAZON: u16 = 0b11 << 1;
    pub const HUBO_INTERRUPCION: u16 = 1 << 3;
    pub const PUERTO_OCUPADO: u16 = 1 << 4;
    pub const ORIGEN: u16 = 0x0A;
}

use reg_ranura as r;

/// Lo que tarda como mucho un comando de ranura en completarse.
const PLAZO_COMANDO_NS: u64 = 1_000_000_000;
/// Lo que se espera a que el enlace levante o caiga.
const PLAZO_ENLACE_NS: u64 = 1_000_000_000;
/// Espera tras cortar la energía, antes de contar con que se fue.
const ESPERA_SIN_ENERGIA_NS: u64 = 1_000_000_000;
const PASO_NS: u64 = 10_000_000;

/// Espera (durmiendo) hasta que `listo` o hasta `plazo_ns`.
pub(super) fn esperar(plazo_ns: u64, mut listo: impl FnMut() -> bool) -> bool {
    let mut esperado = 0;
    loop {
        if listo() {
            return true;
        }
        if esperado >= plazo_ns {
            return false;
        }
        dormir_ns(PASO_NS);
        esperado += PASO_NS;
    }
}

/// Un puerto PCIe con ranura.
pub(super) struct Nativa {
    pub puerto: &'static Funcion,
    o: u16,
    cap: u32,
    /// Informa si el enlace está activo (si no, vale la presencia).
    informa_enlace: bool,
    /// El firmware cedió el control: se puede escribir.
    pub control: bool,
    /// Sus cambios llegan por interrupción (además del sondeo).
    interrumpe: bool,
    /// Capacidad DPC, si el núcleo la encendió.
    dpc: Option<u16>,
    /// Ya se avisó que no confirma los comandos.
    sin_confirmar: bool,
}

/// Una ranura del firmware.
pub(super) struct DeAcpi {
    pub ruta: String,
    /// Bus en el que aparece lo que se conecta y el puente que da a él.
    pub segmento: u16,
    pub bus: u8,
    pub padre: Option<usize>,
    pub dispositivo: u8,
    /// `None` = todas las del aparato.
    pub funcion: Option<u8>,
}

pub(super) enum Tipo {
    Nativa(Nativa),
    Acpi(DeAcpi),
}

/// Lo que se leyó de una ranura.
#[derive(Clone, Copy, Default)]
pub(super) struct Lectura {
    pub tarjeta: bool,
    pub enlace: bool,
    pub seguro_abierto: bool,
    pub pulsado: bool,
    pub falla: bool,
    /// Cambió la presencia o el enlace desde la lectura anterior, aunque
    /// ahora esté igual (solo con el control).
    pub cambio: bool,
}

impl Nativa {
    pub fn nueva(puerto: &'static Funcion) -> Option<Nativa> {
        if !super::reparto::es_ranura(puerto) {
            return None;
        }
        let o = puerto.caps.pcie?;
        Some(Nativa {
            puerto,
            o,
            cap: puerto.leer32(o + r::CAPACIDADES),
            informa_enlace: puerto.leer32(o + pcie::CAP_ENLACE) & r::INFORMA_ENLACE != 0,
            control: false,
            interrumpe: false,
            dpc: None,
            sin_confirmar: false,
        })
    }

    fn tiene(&self, bits: u32) -> bool {
        self.cap & bits != 0
    }

    pub fn numero(&self) -> u32 {
        self.cap >> 19
    }

    fn estado(&self) -> u16 {
        self.puerto.leer16(self.o + r::ESTADO)
    }

    pub fn enlace_activo(&self) -> bool {
        let e = self.puerto.leer16(self.o + pcie::ESTADO_ENLACE);
        e != u16::MAX && e & r::ENLACE_ACTIVO != 0
    }

    /// Toma el control que cedió el firmware: descarta los eventos viejos y,
    /// si el puerto tiene mensajes, pide que avise los cambios. No cambia la
    /// energía ni los indicadores. También al despertar de S3.
    pub fn tomar_control(&mut self, con_dpc: bool) {
        self.control = true;
        self.interrumpe = super::errores_pcie::con_mensajes(self.puerto.indice);
        self.puerto.escribir16(self.o + r::ESTADO, r::EVENTOS | r::COMPLETADO);
        let mut avisos = 0;
        if self.interrumpe {
            avisos = r::INTERRUPCION | r::AVISAR_PRESENCIA;
            if self.informa_enlace {
                avisos |= r::AVISAR_ENLACE;
            }
            for (cap, bit) in
                [(r::BOTON, r::AVISAR_BOTON), (r::CONTROL_ENERGIA, r::AVISAR_FALLA), (r::SENSOR_SEGURO, r::AVISAR_SEGURO)]
            {
                if self.tiene(cap) {
                    avisos |= bit;
                }
            }
        }
        self.mandar(r::AVISOS, avisos);
        self.dpc = None;
        if con_dpc && let Some(d) = self.puerto.caps.dpc {
            self.dpc = Some(d);
            let interrupcion = if self.interrumpe { dpc::INTERRUPCION } else { 0 };
            self.puerto.modificar16(d + dpc::CONTROL, dpc::DISPARO | dpc::INTERRUPCION, dpc::CON_FATALES | interrupcion);
        }
    }

    /// Escribe el control de la ranura y espera a que el comando termine.
    fn mandar(&mut self, limpiar: u16, poner: u16) {
        if !self.control {
            return;
        }
        let registro = self.o + r::CONTROL;
        let viejo = self.puerto.leer16(registro);
        if viejo == u16::MAX {
            return;
        }
        let nuevo = (viejo & !limpiar) | poner;
        if nuevo == viejo {
            return;
        }
        self.puerto.escribir16(self.o + r::ESTADO, r::COMPLETADO);
        self.puerto.escribir16(registro, nuevo);
        if self.tiene(r::SIN_COMPLETADO) || self.sin_confirmar {
            return;
        }
        let puerto = self.puerto;
        let estado = self.o + r::ESTADO;
        if esperar(PLAZO_COMANDO_NS, || puerto.leer16(estado) & r::COMPLETADO != 0) {
            puerto.escribir16(estado, r::COMPLETADO);
        } else if (nuevo ^ viejo) & !r::AVISOS == 0 {
            // Hay puertos que no confirman un comando que solo cambia los
            // avisos (errata CF118 de Intel): no dice nada de los demás.
        } else {
            self.sin_confirmar = true;
            crate::aviso!(
                "aparatos: la ranura de {} no confirmó un comando en 1 s (control {:#06x} → {:#06x}, estado {:#06x}); se sigue sin esperar confirmación",
                puerto.direccion,
                viejo,
                nuevo,
                self.estado()
            );
        }
    }

    fn leer(&mut self) -> Option<Lectura> {
        let mut eventos = 0;
        let mut estado = self.estado();
        if estado == u16::MAX {
            return None;
        }
        if self.control {
            // Se limpia hasta que no quede ninguno: el mensaje solo sale
            // cuando todos estaban limpios y aparece uno.
            for _ in 0..8 {
                let vistos = estado & r::EVENTOS;
                if vistos == 0 {
                    break;
                }
                eventos |= vistos;
                self.puerto.escribir16(self.o + r::ESTADO, vistos);
                estado = self.estado();
                if estado == u16::MAX {
                    return None;
                }
            }
        }
        let tarjeta = estado & r::HAY_TARJETA != 0;
        Some(Lectura {
            tarjeta,
            enlace: if self.informa_enlace { self.enlace_activo() } else { tarjeta },
            seguro_abierto: self.tiene(r::SENSOR_SEGURO) && estado & r::SEGURO_ABIERTO != 0,
            pulsado: self.tiene(r::BOTON) && eventos & r::PULSADO != 0,
            falla: self.tiene(r::CONTROL_ENERGIA) && eventos & r::FALLA != 0,
            cambio: eventos & (r::CAMBIO_PRESENCIA | r::CAMBIO_ENLACE) != 0,
        })
    }

    pub fn encendida(&self) -> bool {
        !self.tiene(r::CONTROL_ENERGIA) || self.puerto.leer16(self.o + r::CONTROL) & r::ENERGIA_APAGADA == 0
    }

    /// Da energía y espera el enlace (hasta 1 s). Devuelve si levantó.
    fn encender(&mut self) -> bool {
        if self.control {
            if self.tiene(r::INTERBLOQUEO) && self.estado() & r::INTERBLOQUEADA == 0 {
                self.mandar(0, r::MOVER_INTERBLOQUEO);
            }
            self.indicador_energia(true);
            if self.tiene(r::CONTROL_ENERGIA) {
                self.mandar(r::ENERGIA_APAGADA, 0);
            }
        }
        if !self.informa_enlace {
            dormir_ns(PLAZO_ENLACE_NS);
            return self.estado() & r::HAY_TARJETA != 0;
        }
        esperar(PLAZO_ENLACE_NS, || self.enlace_activo())
    }

    /// Corta la energía si la controla. Devuelve si la cortó.
    fn apagar(&mut self) -> bool {
        if !self.control {
            return false;
        }
        let corta = self.tiene(r::CONTROL_ENERGIA);
        if corta && self.encendida() {
            self.mandar(0, r::ENERGIA_APAGADA);
            dormir_ns(ESPERA_SIN_ENERGIA_NS);
        }
        self.indicador_energia(false);
        // La caída del enlace que se acaba de provocar no es una novedad.
        self.puerto.escribir16(self.o + r::ESTADO, r::CAMBIO_ENLACE | r::FALLA);
        corta
    }

    fn indicador_energia(&mut self, encendido: bool) {
        if self.tiene(r::INDICADOR_ENERGIA) {
            self.mandar(r::ENERGIA, if encendido { 0x100 } else { 0x300 });
        }
    }

    /// Si el puerto cortó el enlace por un error fatal (DPC), lo libera. `None` si no estaba cortado; `Some(false)` si no se pudo.
    pub fn liberar_contencion(&self) -> Option<bool> {
        let d = self.dpc?;
        let p = self.puerto;
        let estado = p.leer16(d + dpc::ESTADO);
        if estado == u16::MAX || estado & dpc::DISPARADO == 0 {
            return None;
        }
        crate::error!(
            "aparatos: {} cortó el enlace por un error (DPC: estado {:#06x}, razón {}, origen {})",
            p.direccion,
            estado,
            (estado & dpc::RAZON) >> 1,
            Direccion::desde_id(p.direccion.segmento, p.leer16(d + dpc::ORIGEN))
        );
        // El enlace tiene que haber caído y el puerto, terminado con lo suyo.
        let caido = !self.informa_enlace || esperar(PLAZO_ENLACE_NS, || !self.enlace_activo());
        let quieto = esperar(PLAZO_ENLACE_NS, || p.leer16(d + dpc::ESTADO) & dpc::PUERTO_OCUPADO == 0);
        if !caido || !quieto {
            crate::error!(
                "aparatos: {} no se pudo liberar tras cortar el enlace (enlace caído: {}, puerto quieto: {}, estado {:#06x})",
                p.direccion,
                caido,
                quieto,
                p.leer16(d + dpc::ESTADO)
            );
            return Some(false);
        }
        p.escribir16(d + dpc::ESTADO, dpc::DISPARADO | dpc::HUBO_INTERRUPCION);
        if self.estado() & r::HAY_TARJETA != 0 && self.informa_enlace {
            esperar(PLAZO_ENLACE_NS, || self.enlace_activo());
        }
        Some(true)
    }
}

/// El enlace de un puerto está cortado por DPC, o su ranura vacía o sin
/// enlace: reiniciarlo no trae nada de vuelta.
pub(super) fn enlace_cortado(p: &Funcion) -> bool {
    if p.caps.dpc.is_some_and(|d| {
        let e = p.leer16(d + dpc::ESTADO);
        e != u16::MAX && e & dpc::DISPARADO != 0
    }) {
        return true;
    }
    let Some(n) = p.caps.pcie.filter(|_| super::reparto::es_ranura(p)) else { return false };
    let vacia = p.leer16(n + r::ESTADO) & r::HAY_TARJETA == 0;
    let informa = p.leer32(n + pcie::CAP_ENLACE) & r::INFORMA_ENLACE != 0;
    let activo = p.leer16(n + pcie::ESTADO_ENLACE) & r::ENLACE_ACTIVO != 0;
    if informa { !activo } else { vacia }
}

impl DeAcpi {
    fn metodo(&self, nombre: &str) -> String {
        format!("{}.{}", self.ruta, nombre)
    }

    /// Hay algo conectado y funciona (`_STA` bits 0 y 3; sin `_STA`, sí).
    fn presente(&self) -> bool {
        let metodo = self.metodo("_STA");
        if !aml::existe(&metodo) {
            return true;
        }
        match aml::evaluar(&metodo, &[]) {
            Ok(v) => v.como_entero().is_some_and(|s| s & 0b1001 == 0b1001),
            Err(e) => {
                crate::error!("aparatos: {} falló: {}", metodo, e);
                false
            }
        }
    }

    /// Ejecuta `_EJ0(1)` y comprueba que se fue.
    fn expulsar(&self) -> bool {
        let metodo = self.metodo("_EJ0");
        if let Err(e) = aml::evaluar(&metodo, &[Valor::Entero(1)]) {
            crate::error!("aparatos: {} falló: {}", metodo, e);
            return false;
        }
        let con_estado = aml::existe(&self.metodo("_STA"));
        if con_estado && self.presente() {
            crate::error!("aparatos: después de {} el firmware dice que {} sigue presente", metodo, self.ruta);
            return false;
        }
        true
    }

    /// Le cuenta al firmware cómo terminó (`_OST`), si quiere saberlo.
    pub fn informar(&self, evento: u64, estado: u64) {
        informar_ost(&self.ruta, evento, estado);
    }
}

/// `_OST(evento, estado, búfer vacío)` del objeto, si lo tiene.
pub(super) fn informar_ost(ruta: &str, evento: u64, estado: u64) {
    let metodo = format!("{}._OST", ruta);
    if !aml::existe(&metodo) {
        return;
    }
    let argumentos = [Valor::Entero(evento), Valor::Entero(estado), Valor::Bufer(alloc::vec::Vec::new())];
    if let Err(e) = aml::evaluar(&metodo, &argumentos) {
        crate::aviso!("aparatos: {} falló: {}", metodo, e);
    }
}

impl Tipo {
    /// `None` si el puerto no responde.
    pub fn leer(&mut self) -> Option<Lectura> {
        match self {
            Tipo::Nativa(n) => n.leer(),
            Tipo::Acpi(a) => {
                let presente = a.presente();
                Some(Lectura { tarjeta: presente, enlace: presente, ..Lectura::default() })
            }
        }
    }

    pub fn nativa(&self) -> Option<&Nativa> {
        match self {
            Tipo::Nativa(n) => Some(n),
            Tipo::Acpi(_) => None,
        }
    }

    pub fn direccion(&self) -> Direccion {
        match self {
            Tipo::Nativa(n) => n.puerto.direccion,
            Tipo::Acpi(a) => Direccion::nueva(a.segmento, a.bus, a.dispositivo, a.funcion.unwrap_or(0)),
        }
    }

    /// Puente del que cuelga lo que se conecta.
    pub fn puente(&self) -> Option<usize> {
        match self {
            Tipo::Nativa(n) => Some(n.puerto.indice),
            Tipo::Acpi(a) => a.padre,
        }
    }

    /// `f` va directamente en esta ranura.
    pub fn contiene(&self, f: &Funcion) -> bool {
        match self {
            Tipo::Nativa(n) => f.padre == Some(n.puerto.indice),
            Tipo::Acpi(a) => {
                let d = f.direccion;
                f.padre == a.padre
                    && (d.segmento, d.bus, d.dispositivo) == (a.segmento, a.bus, a.dispositivo)
                    && a.funcion.is_none_or(|n| n == d.funcion)
            }
        }
    }

    /// Le da energía y espera el enlace. En una de ACPI lo hace el firmware al
    /// conectar: solo se mira si está.
    pub fn encender(&mut self) -> bool {
        match self {
            Tipo::Nativa(n) => n.encender(),
            Tipo::Acpi(a) => a.presente(),
        }
    }

    /// Corta la energía (si `soltar`, además suelta el interbloqueo o
    /// ejecuta `_EJ0`). Lo que iba en ella ya no lo usa nadie.
    pub fn apagar(&mut self, soltar: bool) -> bool {
        match self {
            Tipo::Nativa(n) => {
                n.apagar();
                if soltar && n.control && n.tiene(r::INTERBLOQUEO) && n.estado() & r::INTERBLOQUEADA != 0 {
                    n.mandar(0, r::MOVER_INTERBLOQUEO);
                }
                true
            }
            Tipo::Acpi(a) => !soltar || a.expulsar(),
        }
    }

    /// Indicador de atención: encendido fijo o apagado. `false` si no se puede.
    pub fn atencion(&mut self, encendido: bool) -> bool {
        match self {
            Tipo::Nativa(n) if n.control && n.tiene(r::INDICADOR_ATENCION) => {
                n.mandar(r::ATENCION, if encendido { 0x40 } else { 0xC0 });
                true
            }
            _ => false,
        }
    }

    /// Indicador de energía parpadeando (cambio en curso) o fijo.
    pub fn parpadear(&mut self, parpadea: bool) {
        if let Tipo::Nativa(n) = self
            && n.tiene(r::INDICADOR_ENERGIA)
        {
            let fijo = if n.encendida() { 0x100 } else { 0x300 };
            n.mandar(r::ENERGIA, if parpadea { 0x200 } else { fijo });
        }
    }

    /// Lo que se sabe de la ranura por su hardware.
    pub fn describir(&self) -> InfoRanura {
        let mut info = InfoRanura { direccion: self.direccion().empacada(), ..InfoRanura::default() };
        match self {
            Tipo::Nativa(n) => {
                info.clase = if n.control { clase_ranura::NATIVA } else { clase_ranura::OBSERVADA };
                info.numero = n.numero();
                for (cap, bit) in [
                    (r::BOTON, capacidad_ranura::BOTON),
                    (r::CONTROL_ENERGIA, capacidad_ranura::CONTROL_ENERGIA),
                    (r::SENSOR_SEGURO, capacidad_ranura::SENSOR_SEGURO),
                    (r::INDICADOR_ATENCION, capacidad_ranura::INDICADOR_ATENCION),
                    (r::INDICADOR_ENERGIA, capacidad_ranura::INDICADOR_ENERGIA),
                    (r::SORPRESA, capacidad_ranura::SORPRESA),
                    (r::INTERBLOQUEO, capacidad_ranura::INTERBLOQUEO),
                ] {
                    if n.tiene(cap) {
                        info.capacidades |= bit;
                    }
                }
                if n.dpc.is_some() {
                    info.capacidades |= capacidad_ranura::CONTENCION;
                }
                let e = n.estado();
                if e != u16::MAX {
                    if n.tiene(r::SENSOR_SEGURO) && e & r::SEGURO_ABIERTO != 0 {
                        info.estado |= estado_ranura::SEGURO_ABIERTO;
                    }
                    if n.tiene(r::INTERBLOQUEO) && e & r::INTERBLOQUEADA != 0 {
                        info.estado |= estado_ranura::INTERBLOQUEADA;
                    }
                    if n.encendida() {
                        info.estado |= estado_ranura::ENCENDIDA;
                    }
                }
            }
            Tipo::Acpi(a) => {
                info.clase = clase_ranura::ACPI;
                let sun = a.metodo("_SUN");
                if aml::existe(&sun) {
                    info.numero = aml::evaluar(&sun, &[]).ok().and_then(|v| v.como_entero()).map_or(0, |n| n as u32);
                }
                info.capacidades = capacidad_ranura::CONTROL_ENERGIA;
            }
        }
        info
    }
}

/// Deja el enlace recién levantado de `p` con el reloj común en los dos
/// extremos, si los dos lo usan, y lo vuelve a entrenar para que lo tome. Solo
/// con nada en uso debajo.
pub(super) fn preparar_enlace(p: &Funcion, abajo: &Funcion) {
    const RELOJ_COMUN: u16 = 1 << 6;
    const REENTRENAR: u16 = 1 << 5;
    const ASPM: u16 = 0b11;
    let (Some(a), Some(b)) = (p.caps.pcie, abajo.caps.pcie) else { return };
    if !matches!(p.caps.tipo_puerto, 0x4 | 0x6) || !matches!(abajo.caps.tipo_puerto, 0x0 | 0x1 | 0x5 | 0x7) {
        return;
    }
    // El ahorro que quedó del aparato anterior no vale para este.
    abajo.modificar16(b + pcie::CONTROL_ENLACE, ASPM, 0);
    p.modificar16(a + pcie::CONTROL_ENLACE, ASPM, 0);
    let comun = |f: &Funcion, o: u16| f.leer16(o + pcie::ESTADO_ENLACE) & r::RELOJ_COMUN != 0;
    let usar = if comun(p, a) && comun(abajo, b) { RELOJ_COMUN } else { 0 };
    let tiene = |f: &Funcion, o: u16| f.leer16(o + pcie::CONTROL_ENLACE) & RELOJ_COMUN;
    if tiene(p, a) == usar && tiene(abajo, b) == usar {
        return;
    }
    abajo.modificar16(b + pcie::CONTROL_ENLACE, RELOJ_COMUN, usar);
    p.modificar16(a + pcie::CONTROL_ENLACE, RELOJ_COMUN, usar);
    // El bit de reentrenar siempre lee 0: se escribe aparte.
    p.modificar16(a + pcie::CONTROL_ENLACE, 0, REENTRENAR);
    if !esperar(PLAZO_ENLACE_NS, || p.leer16(a + pcie::ESTADO_ENLACE) & r::ENTRENANDO == 0) {
        crate::error!(
            "aparatos: el enlace de {} no terminó de entrenarse en 1 s (estado {:#06x})",
            p.direccion,
            p.leer16(a + pcie::ESTADO_ENLACE)
        );
    }
}
