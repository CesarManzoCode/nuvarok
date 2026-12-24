//! El servicio: el arranque por pasos, el bucle de conexiones, la
//! interrupción de la gráfica, la energía y los eventos. Las peticiones se
//! atienden en `peticiones`, la pantalla en `salida` y lo demás en `trabajos`.
//!
//! Todo corre en un hilo: los registros compartidos (índices indirectos,
//! vaciados) no necesitan candados.

mod arranque;
mod enlace;
mod peticiones;
mod salida;
mod trabajos;

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::Cell;

use administrador::{Cliente as ClienteAparatos, bytes_de};
use biblioteca as nv;
use nv::energia::{InformeEnergia, Oyente};
use nv::interfaz::{PLAZO_INFINITO, modo_espera, paquete, senales};
use nv::tiempo::{Duracion, Instante};
use nv::{Canal, Error, Puerto, Recurso, eprintln};

use self::arranque::{Equipo, Etapas};
use self::enlace::Vigilada;
use self::salida::{Salida, Superficie};
use crate::dibujo::Dibujo;
use crate::gpu::Evento;
use crate::interfaz::{Bufer, MemoriaVideo};
use crate::pantalla::SalidaActiva;
use crate::protocolo::{EventoVideo, evento};
use crate::{Entregas, RECURSO_MEMORIA_FISICA, RECURSO_PANTALLA};

const CLAVE_ENERGIA: u64 = 0;
const CLAVE_INTERRUPCION: u64 = 1;
/// Las conexiones usan claves desde aquí.
const PRIMERA_CLAVE: u64 = 16;
/// Lugar en el canal de un suscriptor con avisos pendientes: solo despierta.
const CLAVE_SALIDA: u64 = 1 << 30;
const NOMBRE_ENERGIA: &str = "video";
/// Cada cuánto se mira si se conectó o desconectó un monitor.
const PERIODO_CONEXION: Duracion = Duracion::desde_ms(500);
/// Con la interrupción de vsync pedida, cuánto puede tardar en llegar antes de
/// pasar a sondear.
const PLAZO_AVISO_VSYNC: Duracion = Duracion::desde_ms(200);
const PERIODO_VIGILIA_VSYNC: Duracion = Duracion::desde_ms(50);
/// «NUVAROK» en la memoria de video antes de dormir.
const TESTIGO: u64 = 0x004b_4f52_4156_554e;
/// Cuántas líneas de avisos se guardan para el informe.
const MAX_DIARIO: usize = 64;

/// Cómo se sabe que empezó un cuadro mientras alguien lo pida.
#[derive(Clone, Copy)]
enum Vsync {
    Quieto,
    /// Por la interrupción de pantalla; `ultimo` es cuándo llegó la anterior.
    Aviso { salida: SalidaActiva, ultimo: Instante },
    /// Sin interrupción: se espera cada cuadro mirando el contador.
    Sondeo,
}

struct Conexion {
    clave: u64,
    canal: Canal,
    /// Su cliente en `dibujo` (su espacio en la gráfica), si ya lo abrió.
    dibujo: Option<u32>,
    /// Los trabajos que mandó.
    trabajos: Vec<u64>,
    /// Canal de eventos y máscara.
    suscripcion: Option<(nv::canal::Buzon, u32)>,
}

pub(crate) struct Servicio {
    puerto: Puerto,
    conexiones: Vec<Conexion>,
    siguiente_clave: u64,
    etapas: Etapas,
    equipo: Option<Equipo>,
    recurso_pantalla: Option<Recurso>,
    salida: Salida,
    superficies: BTreeMap<u32, Superficie>,
    siguiente_superficie: u32,
    energia: Option<Oyente>,
    cuenta_energia: InformeEnergia,
    dormido: bool,
    vsync: Vsync,
    /// Se recuperó un motor y la aceleración todavía no se volvió a preparar.
    motor_recuperado: Cell<bool>,
    /// La última valla de aceleración entregada y hasta cuál pudo perderse.
    ultima_valla: u64,
    vallas_perdidas: u64,
    /// La tabla de la GART guardada al dormir.
    tabla_gart: Option<Vec<u8>>,
    diario: Vec<String>,
    /// El informe y las pruebas que se están entregando a trozos.
    informe: String,
    pruebas: String,
    proxima_revision: Instante,
}

/// Corre el manejador de video en el hilo que lo llama: toma la gráfica con
/// `aparatos` (conexión con el administrador), arranca lo que se pueda y
/// atiende por `canal`. Solo vuelve si el puerto del servicio falla. Lo que no
/// arranque queda dicho en el informe; cada petición que lo necesite lo dice.
pub fn servir(canal: Canal, aparatos: Canal, entregas: Entregas) -> i64 {
    match Servicio::iniciar(canal, aparatos, entregas) {
        Ok(mut s) => s.atender(),
        Err(e) => {
            eprintln!("video: no se pudo crear el puerto del servicio: {} ({:?})", e.nombre(), e);
            -(e as i64)
        }
    }
}

impl Servicio {
    fn iniciar(canal: Canal, aparatos: Canal, entregas: Entregas) -> Result<Servicio, Error> {
        let puerto = Puerto::crear()?;
        let mut recurso_pantalla = None;
        let mut memoria_fisica = None;
        for (nombre, recurso) in entregas.recursos {
            match nombre.as_str() {
                RECURSO_PANTALLA => recurso_pantalla = Some(recurso),
                RECURSO_MEMORIA_FISICA => memoria_fisica = Some(recurso),
                _ => eprintln!("video: recurso inicial desconocido «{}»", nombre),
            }
        }
        let mut etapas = Etapas::default();
        let aparatos = ClienteAparatos::nuevo(aparatos);
        let equipo = arranque::arrancar(
            &mut etapas,
            &aparatos,
            memoria_fisica.as_ref(),
            &entregas.archivos,
            &puerto,
            CLAVE_INTERRUPCION,
        );
        let mut s = Servicio {
            puerto,
            conexiones: Vec::new(),
            siguiente_clave: PRIMERA_CLAVE,
            etapas,
            equipo,
            recurso_pantalla,
            salida: Salida::default(),
            superficies: BTreeMap::new(),
            siguiente_superficie: 1,
            energia: None,
            cuenta_energia: InformeEnergia::default(),
            dormido: false,
            vsync: Vsync::Quieto,
            motor_recuperado: Cell::new(false),
            ultima_valla: 0,
            vallas_perdidas: 0,
            tabla_gart: None,
            diario: Vec::new(),
            informe: String::new(),
            pruebas: String::new(),
            proxima_revision: Instante::ahora(),
        };
        s.oir_energia();
        s.mirar_conectores();
        // El firmware deja la imagen sin audio: se enciende en la salida que
        // ya está a la vista.
        s.encender_audio();
        s.agregar_conexion(canal)?;
        Ok(s)
    }

    fn anotar(&mut self, linea: String) {
        eprintln!("video: {}", linea);
        if self.diario.len() >= MAX_DIARIO {
            self.diario.remove(0);
        }
        self.diario.push(linea);
    }

    fn oir_energia(&mut self) {
        match nv::energia::oyente(NOMBRE_ENERGIA) {
            Ok(o) => match self.puerto.observar(o.evento(), CLAVE_ENERGIA, senales::SENALADO, modo_espera::NIVEL) {
                Ok(()) => {
                    self.cuenta_energia.suscrito = 1;
                    self.energia = Some(o);
                }
                Err(e) => self.anotar(format!("FALLO energía: no se pueden observar sus eventos: {:?} ({})", e, e.nombre())),
            },
            Err(e) => self.anotar(format!("FALLO energía: sin oyente: {:?} ({}); no sabrá cuándo reanudar", e, e.nombre())),
        }
    }

    fn agregar_conexion(&mut self, canal: Canal) -> Result<(), Error> {
        let clave = self.siguiente_clave;
        self.puerto.observar(&canal, clave, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL)?;
        self.siguiente_clave += 1;
        self.conexiones.push(Conexion { clave, canal, dibujo: None, trabajos: Vec::new(), suscripcion: None });
        Ok(())
    }

    /// Suelta todo lo de una conexión cerrada.
    fn cerrar_conexion(&mut self, clave: u64) {
        let Some(i) = self.conexiones.iter().position(|c| c.clave == clave) else { return };
        if self.salida.es_de(clave) {
            self.liberar_pantalla();
        }
        let conexion = self.conexiones.remove(i);
        let _ = self.puerto.cancelar_espera(clave);
        if let Some(id) = conexion.dibujo {
            self.cerrar_dibujo(id);
        }
        self.terminar_aceleracion();
        // La memoria que la pantalla todavía lea no se devuelve.
        match self.terminar_cambio() {
            Ok(()) => self.superficies.retain(|_, s| s.duena != clave),
            Err(f) => self.anotar(format!("FALLO al cerrar una conexión, sus superficies se conservan: {}", f.texto)),
        }
    }

    fn atender(&mut self) -> i64 {
        loop {
            self.ajustar_vsync();
            let plazo = if matches!(self.vsync, Vsync::Sondeo) {
                Instante::ahora().plazo()
            } else if matches!(self.vsync, Vsync::Aviso { .. }) {
                Instante::ahora().mas(PERIODO_VIGILIA_VSYNC).plazo()
            } else if self.suscritos(evento::CONEXION) || self.salida.duena.is_some() {
                self.proxima_revision.plazo()
            } else {
                PLAZO_INFINITO
            };
            let buzones = self.conexiones.iter_mut().filter_map(|c| c.suscripcion.as_mut().map(|s| &mut s.0));
            nv::canal::vaciar_buzones(&self.puerto, CLAVE_SALIDA, buzones);
            match self.puerto.esperar_varios(64, plazo) {
                Ok(paquetes) => {
                    for p in paquetes {
                        match p.tipo {
                            paquete::INTERRUPCION if p.clave == CLAVE_INTERRUPCION => self.atender_interrupcion(),
                            paquete::SENAL if p.clave == CLAVE_ENERGIA => self.atender_energia(),
                            paquete::SENAL => self.atender_conexion(p.clave),
                            _ => {}
                        }
                    }
                }
                Err(Error::PlazoVencido) | Err(Error::Interrumpido) => {}
                Err(e) => {
                    eprintln!("video: PuertoEsperar falló: {} ({:?}); el servicio termina", e.nombre(), e);
                    return -(e as i64);
                }
            }
            if matches!(self.vsync, Vsync::Sondeo) {
                self.sondear_vsync();
            }
            if Instante::ahora() >= self.proxima_revision {
                self.proxima_revision = Instante::ahora().mas(PERIODO_CONEXION);
                if !self.dormido {
                    self.revisar_conectores();
                    self.vigilar_motores();
                }
            }
        }
    }

    fn atender_interrupcion(&mut self) {
        let Some(e) = self.equipo.as_mut() else { return };
        let mut avisos = Vec::new();
        let mut de_pantalla = false;
        if let Some(m) = &e.motores {
            for suceso in m.interrupcion() {
                match suceso {
                    Evento::FalloMemoria(f) => avisos.push(f.texto()),
                    Evento::OrdenRechazada(t) => avisos.push(t),
                    Evento::Pantalla(_) => de_pantalla = true,
                    Evento::Valla(_) | Evento::Otro(_) => {}
                }
            }
            if let Some(d) = e.dibujo.as_mut() {
                d.atender(&Vigilada { gpu: m, recuperado: &self.motor_recuperado });
            }
        }
        if let Some(i) = &e.interrupcion {
            if let Err(error) = i.confirmar() {
                let texto = format!("FALLO interrupción: InterrupcionConfirmar: {:?} ({})", error, error.nombre());
                self.anotar(texto);
            }
        }
        for a in avisos {
            self.anotar(format!("aviso de la gráfica: {}", a));
        }
        self.tras_recuperar();
        if de_pantalla {
            self.interrupcion_de_pantalla();
        }
    }

    /// Un suceso del motor de pantalla: un blanqueo o, si no lo es, algo de los
    /// conectores.
    fn interrupcion_de_pantalla(&mut self) {
        let Some(e) = &self.equipo else { return };
        let Some(p) = &e.pantalla else { return };
        let llegaron = p.atender_vsync(&*e.regs);
        if llegaron.is_empty() {
            self.revisar_conectores();
        } else if let Vsync::Aviso { salida, .. } = self.vsync {
            if llegaron.contains(&salida) {
                let ahora = Instante::ahora();
                self.vsync = Vsync::Aviso { salida, ultimo: ahora };
                self.avisar(evento::VSYNC, 0, ahora.como_ns() as u64);
            }
        }
    }

    /// Pide o quita la interrupción de vsync según quién la espere; si no
    /// llega, se pasa a sondear.
    fn ajustar_vsync(&mut self) {
        let quiere = self.suscritos(evento::VSYNC) && !self.dormido && !self.salida_apagada();
        let salida = if quiere { self.salida_actual() } else { None };
        let Some(e) = &self.equipo else { return };
        let Some(p) = &e.pantalla else { return };
        let regs = &*e.regs;
        let mut fallo = None;
        let nuevo = match (salida, self.vsync) {
            (None, Vsync::Aviso { salida, .. }) => {
                // Si la salida ya no está, no queda nada que quitar.
                let _ = p.avisar_vsync(regs, &salida, false);
                Vsync::Quieto
            }
            (None, _) => Vsync::Quieto,
            (Some(s), Vsync::Aviso { salida, ultimo }) if s == salida => {
                if ultimo.transcurrido() > PLAZO_AVISO_VSYNC {
                    let _ = p.avisar_vsync(regs, &salida, false);
                    fallo = Some(String::from("la interrupción de vsync no llega: se sondea cada cuadro"));
                    Vsync::Sondeo
                } else {
                    return;
                }
            }
            (Some(_), Vsync::Sondeo) => return,
            (Some(salida), _) => {
                let con_interrupcion = e.motores.is_some() && e.interrupcion.is_some();
                match p.avisar_vsync(regs, &salida, con_interrupcion) {
                    Ok(()) if con_interrupcion => Vsync::Aviso { salida, ultimo: Instante::ahora() },
                    Ok(()) => Vsync::Sondeo,
                    Err(f) => {
                        fallo = Some(format!("al pedir la interrupción de vsync: {}", f));
                        Vsync::Sondeo
                    }
                }
            }
        };
        self.vsync = nuevo;
        if let Some(f) = fallo {
            self.anotar(f);
        }
    }

    /// La programación de la pantalla cambió: la interrupción se pide de nuevo.
    fn rearmar_vsync(&mut self) {
        self.vsync = Vsync::Quieto;
    }

    /// Recupera los motores que dejaron de avanzar.
    fn vigilar_motores(&mut self) {
        let Some(e) = self.equipo.as_mut() else { return };
        let Some(m) = &e.motores else { return };
        let ahora = Instante::ahora().como_ns() as u64 / 1000;
        let Some(hecho) = m.vigilar(ahora) else { return };
        self.motor_recuperado.set(true);
        if let Some(d) = e.dibujo.as_mut() {
            // Primero recoge lo que se perdió y después vuelve a contar con
            // los motores.
            d.atender(&Vigilada { gpu: m, recuperado: &self.motor_recuperado });
            d.motores_repuestos();
        }
        self.anotar(format!("aviso de la gráfica: {}", hecho));
        self.tras_recuperar();
    }

    fn suscritos(&self, tipo: u32) -> bool {
        self.conexiones.iter().any(|c| c.suscripcion.as_ref().is_some_and(|s| s.1 & tipo != 0))
    }

    /// Manda un evento a quien lo pidió; a quien va lento se le guarda, salvo el
    /// vsync, que lo repone el siguiente.
    fn avisar(&mut self, tipo: u32, a: u32, b: u64) {
        let e = EventoVideo { tipo, a, b };
        for c in &mut self.conexiones {
            let Some((buzon, mascara)) = &mut c.suscripcion else { continue };
            if *mascara & tipo == 0 {
                continue;
            }
            let enviado = if tipo == evento::VSYNC {
                if buzon.pendiente() { Ok(()) } else { buzon.canal.escribir(bytes_de(&e)) }
            } else {
                buzon.enviar(bytes_de(&e))
            };
            if enviado == Err(Error::ParCerrado) {
                c.suscripcion = None;
            }
        }
    }

    fn sondear_vsync(&mut self) {
        match self.esperar_vsync() {
            Ok(instante) => self.avisar(evento::VSYNC, 0, instante as u64),
            Err(e) => {
                self.anotar(format!("FALLO vsync: {}; se dejan de avisar", e.texto));
                for c in &mut self.conexiones {
                    if let Some(s) = c.suscripcion.as_mut() {
                        s.1 &= !evento::VSYNC;
                    }
                }
            }
        }
    }

    fn atender_energia(&mut self) {
        let mascara = match &self.energia {
            Some(o) => o.leer(),
            None => return,
        };
        if mascara & nv::energia::SUSPENDIENDO != 0 {
            self.cuenta_energia.suspensiones += 1;
            self.suspender();
            if let Some(o) = &self.energia {
                o.confirmar();
            }
        }
        if mascara & nv::energia::REANUDADO != 0 {
            self.cuenta_energia.reanudaciones += 1;
            self.reanudar();
        }
    }

    fn suspender(&mut self) {
        self.dormido = true;
        self.rearmar_vsync();
        self.terminar_aceleracion();
        self.apagar_audio();
        let Some(e) = &self.equipo else { return };
        let fallo = e.motores.as_ref().and_then(|m| m.suspender().err());
        if let Some(t) = &e.testigo {
            // SEGURIDAD: la página del testigo es solo de este servicio.
            unsafe { t.puntero().cast::<u64>().write_volatile(TESTIGO) };
        }
        e.memorias.vaciar_hdp();
        self.tabla_gart = e.memorias.copiar_gart();
        if let Some(f) = fallo {
            self.anotar(format!("FALLO al suspender el motor gráfico: {}", f));
        }
    }

    /// Si la memoria de video conserva lo de antes de dormir.
    fn video_conservado(&self) -> bool {
        let Some(e) = &self.equipo else { return true };
        let Some(t) = &e.testigo else { return true };
        e.memorias.vaciar_hdp();
        // SEGURIDAD: la página del testigo es solo de este servicio.
        unsafe { t.puntero().cast::<u64>().read_volatile() == TESTIGO }
    }

    /// Al volver de dormir la memoria de video se conserva y el motor se
    /// reanuda; tras hibernar se perdió y todo lo que había en ella se arma de
    /// nuevo.
    fn reanudar(&mut self) {
        self.dormido = false;
        let conservado = self.video_conservado();
        let mut fallos = if conservado { self.reanudar_motores() } else { self.rehacer_grafica() };
        if let Some(e) = self.equipo.as_mut() {
            if let Some(a) = e.aceleracion.as_mut() {
                if let Err(f) = a.reanudar(&e.memorias) {
                    fallos.push(format!("la aceleración: {}", f));
                }
            }
        }
        let mut bien = fallos.is_empty();
        for f in fallos {
            self.anotar(format!("FALLO al reanudar {}", f));
        }
        bien &= self.reponer_pantalla();
        if bien {
            self.cuenta_energia.retomados += 1;
        } else {
            self.cuenta_energia.fallidos += 1;
        }
        self.avisar(evento::RECUPERADO, u32::from(!conservado), 0);
    }

    fn reanudar_motores(&mut self) -> Vec<String> {
        let mut fallos = Vec::new();
        let Some(e) = self.equipo.as_mut() else { return fallos };
        if let Some(m) = &e.motores {
            if let Err(f) = m.reanudar() {
                fallos.push(format!("el motor gráfico: {}", f));
            }
        }
        if let Some(d) = e.dibujo.as_mut() {
            d.motores_repuestos();
        }
        fallos
    }

    /// Sin la memoria de video: la tabla de la GART se repone, la pantalla se
    /// vuelve a leer y el motor y el dibujo se crean otra vez. Los espacios de
    /// los clientes se pierden.
    fn rehacer_grafica(&mut self) -> Vec<String> {
        let mut fallos = Vec::new();
        for c in &mut self.conexiones {
            c.dibujo = None;
            c.trabajos.clear();
        }
        let Some(e) = self.equipo.as_mut() else { return fallos };
        // Antes de armar lo nuevo se suelta lo viejo: al soltarse, el motor
        // viejo apaga los anillos de interrupciones.
        e.dibujo = None;
        if let Some(copia) = &self.tabla_gart {
            if let Err(f) = e.memorias.reponer_gart(copia) {
                fallos.push(format!("la GART: {}", f));
            }
        }
        let habia_motor = e.motores.take().is_some();
        if let (Some(_), Some(atom)) = (&e.pantalla, e.atom.as_mut()) {
            match enlace::Pantalla::tomar(&*e.regs, atom) {
                Ok(p) => e.pantalla = Some(p),
                Err(f) => fallos.push(format!("la pantalla: {}", f)),
            }
        }
        let Some(gart) = e.memorias.gart().filter(|_| habia_motor) else { return fallos };
        match arranque::motor_grafico(&e.regs, gart, &e.memorias, &e.microcodigo) {
            Ok(m) => {
                for (nombre, r) in m.etapas() {
                    if let Err(f) = r {
                        fallos.push(format!("el motor gráfico, {}: {}", nombre, f));
                    }
                }
                match Dibujo::nuevo(&m, &e.memorias) {
                    Ok(d) => e.dibujo = Some(d),
                    Err(f) => fallos.push(format!("el dibujo: {}", f)),
                }
                e.motores = Some(m);
            }
            Err(f) => fallos.push(format!("el motor gráfico: {}", f)),
        }
        fallos
    }

    fn atender_conexion(&mut self, clave: u64) {
        loop {
            let Some(i) = self.conexiones.iter().position(|c| c.clave == clave) else { return };
            let peticion = match self.conexiones[i].canal.leer_peticion() {
                Ok(p) => p,
                Err(Error::DebeEsperar) => return,
                Err(Error::FormatoInvalido) => continue,
                Err(Error::ParCerrado) => {
                    self.cerrar_conexion(clave);
                    return;
                }
                Err(e) => {
                    eprintln!("video: no se pudo leer una petición: {} ({:?}); se cierra la conexión", e.nombre(), e);
                    self.cerrar_conexion(clave);
                    return;
                }
            };
            self.atender_peticion(clave, peticion);
        }
    }
}
