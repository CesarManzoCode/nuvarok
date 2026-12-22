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

use administrador::{Cliente as ClienteAparatos, bytes_de};
use biblioteca as nv;
use nv::energia::{InformeEnergia, Oyente};
use nv::interfaz::{PLAZO_INFINITO, modo_espera, paquete, senales};
use nv::tiempo::{Duracion, Instante};
use nv::{Canal, Error, Puerto, Recurso, eprintln};

use self::arranque::{Equipo, Etapas};
use self::salida::{Salida, Superficie};
use crate::protocolo::{EventoVideo, evento};
use crate::{Entregas, RECURSO_MEMORIA_FISICA, RECURSO_PANTALLA};

const CLAVE_ENERGIA: u64 = 0;
const CLAVE_INTERRUPCION: u64 = 1;
/// Las conexiones usan claves desde aquí.
const PRIMERA_CLAVE: u64 = 16;
const NOMBRE_ENERGIA: &str = "video";
/// Cada cuánto se mira si se conectó o desconectó un monitor.
const PERIODO_CONEXION: Duracion = Duracion::desde_ms(500);
/// Cuántas líneas de avisos se guardan para el informe.
const MAX_DIARIO: usize = 64;

struct Conexion {
    clave: u64,
    canal: Canal,
    /// Su cliente en `dibujo` (su espacio en la gráfica), si ya lo abrió.
    dibujo: Option<u32>,
    /// Los trabajos que mandó.
    trabajos: Vec<u64>,
    /// Canal de eventos y máscara.
    suscripcion: Option<(Canal, u32)>,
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
        self.superficies.retain(|_, s| s.duena != clave);
    }

    fn atender(&mut self) -> i64 {
        loop {
            let vsync = self.suscritos(evento::VSYNC) && !self.dormido && self.salida_actual().is_some();
            let plazo = if vsync {
                Instante::ahora().plazo()
            } else if self.suscritos(evento::CONEXION) || self.salida.duena.is_some() {
                self.proxima_revision.plazo()
            } else {
                PLAZO_INFINITO
            };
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
            if vsync {
                self.avisar_vsync();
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
        if let Some(m) = e.motores.as_ref() {
            m.interrupcion();
            avisos = m.tomar_avisos();
        }
        if let (Some(d), Some(m)) = (e.dibujo.as_mut(), e.motores.as_ref()) {
            d.atender(m);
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
    }

    /// Recupera los motores que dejaron de avanzar.
    fn vigilar_motores(&mut self) {
        let Some(m) = self.equipo.as_ref().and_then(|e| e.motores.as_ref()) else { return };
        let ahora = Instante::ahora().como_ns() as u64 / 1000;
        let mut hecho = m.vigilar(ahora);
        hecho.extend(m.tomar_avisos());
        for h in hecho {
            self.anotar(format!("aviso de la gráfica: {}", h));
        }
    }

    fn suscritos(&self, tipo: u32) -> bool {
        self.conexiones.iter().any(|c| c.suscripcion.as_ref().is_some_and(|s| s.1 & tipo != 0))
    }

    /// Manda un evento a quien lo pidió; quien no lo lee lo pierde.
    fn avisar(&mut self, tipo: u32, a: u32, b: u64) {
        let e = EventoVideo { tipo, a, b };
        for c in &mut self.conexiones {
            let Some((canal, mascara)) = &c.suscripcion else { continue };
            if mascara & tipo != 0 && canal.escribir(bytes_de(&e)) == Err(Error::ParCerrado) {
                c.suscripcion = None;
            }
        }
    }

    fn avisar_vsync(&mut self) {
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
        self.terminar_aceleracion();
        self.apagar_audio();
        let fallo = self.equipo.as_ref().and_then(|e| e.motores.as_ref()).and_then(|m| m.suspender().err());
        if let Some(f) = fallo {
            self.anotar(format!("FALLO al suspender el motor gráfico: {}", f));
        }
    }

    /// Al volver de dormir o hibernar la pantalla y el motor están como recién
    /// encendidos y la memoria de video pudo perderse.
    fn reanudar(&mut self) {
        self.dormido = false;
        let mut bien = true;
        if let Some(e) = self.equipo.as_mut() {
            let mut fallos = Vec::new();
            if let Some(m) = e.motores.as_ref() {
                if let Err(f) = m.reanudar() {
                    fallos.push(format!("el motor gráfico: {}", f));
                }
            }
            if let Some(a) = e.aceleracion.as_mut() {
                if let Err(f) = a.reanudar(&e.memorias) {
                    fallos.push(format!("la aceleración: {}", f));
                }
            }
            if let Some(d) = e.dibujo.as_mut() {
                d.motores_repuestos();
            }
            for f in fallos {
                bien = false;
                self.anotar(format!("FALLO al reanudar {}", f));
            }
        }
        bien &= self.reponer_pantalla();
        if bien {
            self.cuenta_energia.retomados += 1;
        } else {
            self.cuenta_energia.fallidos += 1;
        }
        self.avisar(evento::RECUPERADO, 1, 0);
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
