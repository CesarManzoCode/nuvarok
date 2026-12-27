//! Un puerto serie sobre USB: la cola de lo que llega, la escritura, abrir y
//! cerrar, dormir y el retiro. Cada chip implementa `Chip` con sus órdenes y
//! `armar` hace el controlador, con uno o varios puertos.
//!
//! Al abrir un puerto se enciende, se le pone su modo, se levantan DTR y RTS y
//! empieza a pedir datos; al cerrarlo se bajan y se deja de pedir.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use biblioteca as nv;
use controlador::avisos::Avisos;
use controlador::familias::periferico::{
    ControladorPeriferico, ErroresSerie, Flujo, Funcion, InfoSerie, LineasSerie, ModoBits, ModoSerial, PuertoSerial, Rs485,
};
use controlador::familias::{Comun, Reanudacion};
use controlador::modulo::Diario;
use controlador::{Causa, Fallo, espera};
use nv::interfaz::Paquete;
use nv::sinc::Mutex;

use crate::usb::{Entrada, Salida, Usb};

/// Avisos de cada puerto: `4 * puerto + …`.
const DATOS: u32 = 0;
const ESCRITURA: u32 = 1;
const ESTADO: u32 = 2;
const POR_PUERTO: u32 = 4;
/// El aviso de que el aparato se desenchufó.
const RETIRO: u32 = 200;
/// Puertos de un aparato como mucho: hasta aquí llegan sus avisos.
const MAX_PUERTOS: usize = 32;
/// Lo que se manda en una transferencia.
const TROZO: usize = 4096;
const PLAZO_ESCRITURA_MINIMO_MS: u32 = 100;
/// Un corte no dura más: el hilo que lo pide espera.
const MAX_CORTE_MS: u32 = 5_000;

/// Lo que el chip fue diciendo además de los datos.
#[derive(Clone, Copy, Debug, Default)]
pub struct Recibido {
    pub errores: ErroresSerie,
    /// Las líneas, en los chips que las avisan.
    pub lineas: Option<LineasSerie>,
    /// El transmisor del chip quedó vacío, en los que lo avisan.
    pub vacio: Option<bool>,
}

/// Lo propio de un chip, para un puerto.
pub trait Chip: Send + Sync {
    fn info(&self) -> InfoSerie;
    /// Programa el modo y devuelve el que quedó.
    fn fijar_modo(&self, usb: &Usb, modo: &ModoSerial) -> Result<ModoSerial, Fallo>;
    fn dtr_rts(&self, usb: &Usb, dtr: bool, rts: bool) -> Result<(), Fallo>;
    fn corte(&self, usb: &Usb, activo: bool) -> Result<(), Fallo>;
    fn lineas(&self, _usb: &Usb, recibido: &Recibido) -> Result<LineasSerie, Fallo> {
        recibido.lineas.ok_or_else(|| Fallo::nuevo(Causa::Lleno, "el chip todavía no avisó cómo están las líneas"))
    }
    /// Enciende el puerto.
    fn abrir(&self, _usb: &Usb) -> Result<(), Fallo> {
        Ok(())
    }
    fn cerrar(&self, _usb: &Usb) {}
    /// Deja en un paquete recibido solo los datos y anota lo demás.
    fn datos(&self, _paquete: &mut Vec<u8>, _recibido: &mut Recibido) {}
    /// Como `datos`, en los aparatos que mandan lo de todos sus puertos por un
    /// mismo punto: deja lo de este y devuelve lo de los otros `(puerto, datos)`.
    fn repartir(&self, paquete: &mut Vec<u8>, recibido: &mut Recibido) -> Vec<(usize, Vec<u8>)> {
        self.datos(paquete, recibido);
        Vec::new()
    }
    /// El segundo punto de entrada y de salida, en los chips que se turnan.
    fn alternos(&self) -> (Option<u8>, Option<u8>) {
        (None, None)
    }
    /// Cuántos bytes caben ahora en el chip, en los que hay que preguntarlo
    /// antes de mandar; `None` si basta con mandar.
    fn sitio(&self, _usb: &Usb) -> Result<Option<usize>, Fallo> {
        Ok(None)
    }
    /// Bytes por transferencia de salida como mucho.
    fn largo_de_escritura(&self) -> usize {
        TROZO
    }
    /// Un paquete del punto de estado.
    fn estado(&self, _paquete: &[u8], _recibido: &mut Recibido) {}
    /// Pone a lo que se manda el encabezado que el chip pida; `None` si va tal cual.
    fn enmarcar(&self, _datos: &[u8]) -> Option<Vec<u8>> {
        None
    }
    /// Como `enmarcar`, pero sobre cada trozo ya cortado a lo que dijo
    /// `sitio`: en los chips cuyo encabezado lleva el largo y cuyo sitio cambia.
    /// El resultado no pasa de `largo_de_escritura`.
    fn enmarcar_trozo(&self, _trozo: &[u8]) -> Option<Vec<u8>> {
        None
    }
    /// Si la escritura termina con un paquete vacío cuando hace falta.
    fn cierra_con_vacio(&self) -> bool {
        false
    }
    /// Tira lo que el chip tenga guardado.
    fn vaciar(&self, _usb: &Usb, _entrada: bool, _salida: bool) -> Result<(), Fallo> {
        Ok(())
    }
    /// Cómo está ahora el transmisor, en los chips que se pueden preguntar.
    fn transmisor_vacio(&self, _usb: &Usb, recibido: &Recibido) -> Result<Option<bool>, Fallo> {
        Ok(recibido.vacio)
    }
    fn rs485(&self, _usb: &Usb, _modo: Option<Rs485>) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("RS-485 en este chip"))
    }
    fn latencia(&self, _usb: &Usb, _ms: u8) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("cambiar el temporizador de latencia en este chip"))
    }
    fn modo_bits(&self, _usb: &Usb, _modo: ModoBits, _salidas: u8) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("usar los pines como bits en este chip"))
    }
    fn leer_pines(&self, _usb: &Usb) -> Result<u32, Fallo> {
        Err(Fallo::no_soportado("leer los pines de este chip"))
    }
    fn escribir_pines(&self, _usb: &Usb, _mascara: u32, _valores: u32) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("escribir los pines de este chip"))
    }
    fn eeprom_leer(&self, _usb: &Usb) -> Result<Vec<u8>, Fallo> {
        Err(Fallo::no_soportado("leer la EEPROM de este chip"))
    }
    fn eeprom_escribir(&self, _usb: &Usb, _datos: &[u8]) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("escribir la EEPROM de este chip"))
    }
}

/// Los puntos de un puerto.
#[derive(Clone, Copy, Debug)]
pub struct Puntos {
    pub entrada: u8,
    /// Bytes por transferencia de entrada: un múltiplo del paquete del punto.
    pub largo_entrada: usize,
    pub salida: u8,
    /// El punto de interrupción de estado y su largo.
    pub estado: Option<(u8, usize)>,
}

struct Interno {
    modo: ModoSerial,
    dtr: bool,
    rts: bool,
    abierto: bool,
    recibido: Recibido,
}

/// Un puerto serie USB.
pub struct Puerto {
    usb: Arc<Usb>,
    chip: Box<dyn Chip>,
    entrada: Entrada,
    salida: Salida,
    estado: Option<Entrada>,
    avisos: Avisos,
    interno: Mutex<Interno>,
    retirado: Arc<AtomicBool>,
}

impl Puerto {
    fn vivo(&self) -> Result<(), Fallo> {
        if self.retirado.load(Ordering::Acquire) {
            return Err(Fallo::ausente("el adaptador serie"));
        }
        Ok(())
    }

    fn arrancar_lectura(&self) -> Result<(), Fallo> {
        self.entrada.arrancar(&self.usb, &self.avisos)?;
        if let Some(e) = &self.estado {
            e.arrancar(&self.usb, &self.avisos)?;
        }
        Ok(())
    }

    fn parar_lectura(&self) {
        self.entrada.parar(&self.usb);
        if let Some(e) = &self.estado {
            e.parar(&self.usb);
        }
    }

    /// Lo que el chip tenía antes de dormir, puesto otra vez.
    fn restaurar(&self) -> Result<(), Fallo> {
        let (abierto, modo, dtr, rts) = {
            let i = self.interno.tomar();
            (i.abierto, i.modo, i.dtr, i.rts)
        };
        if !abierto {
            return Ok(());
        }
        self.chip.abrir(&self.usb)?;
        self.chip.fijar_modo(&self.usb, &modo)?;
        self.chip.dtr_rts(&self.usb, dtr, rts)?;
        self.arrancar_lectura()
    }
}

impl PuertoSerial for Puerto {
    fn abrir(&self) -> Result<(), Fallo> {
        self.vivo()?;
        self.chip.abrir(&self.usb).map_err(|f| f.en("abrir el puerto"))?;
        let modo = self.interno.tomar().modo;
        let quedo = self.chip.fijar_modo(&self.usb, &modo).map_err(|f| f.en("programar el modo al abrir"))?;
        self.chip.vaciar(&self.usb, true, true)?;
        self.entrada.vaciar();
        self.salida.reiniciar_turno();
        {
            let mut i = self.interno.tomar();
            i.modo = quedo;
            i.recibido = Recibido::default();
            i.abierto = true;
            (i.dtr, i.rts) = (true, true);
        }
        self.arrancar_lectura()?;
        self.chip.dtr_rts(&self.usb, true, true)
    }

    fn cerrar(&self) {
        {
            let mut i = self.interno.tomar();
            if !i.abierto {
                return;
            }
            i.abierto = false;
            (i.dtr, i.rts) = (false, false);
        }
        if self.vivo().is_ok() {
            let _ = self.chip.dtr_rts(&self.usb, false, false);
        }
        self.parar_lectura();
        if self.vivo().is_ok() {
            self.chip.cerrar(&self.usb);
        }
    }

    fn info(&self) -> InfoSerie {
        self.chip.info()
    }

    fn modo(&self) -> ModoSerial {
        self.interno.tomar().modo
    }

    fn fijar_modo(&self, modo: ModoSerial) -> Result<ModoSerial, Fallo> {
        self.vivo()?;
        if !(5..=8).contains(&modo.bits) || modo.baudios == 0 {
            return Err(Fallo::nuevo(Causa::Argumento, format!("{} baudios y {} bits no son un modo de puerto serie", modo.baudios, modo.bits)));
        }
        // Lo que ya se mandó tiene que salir con el modo de antes.
        self.drenar(1_000)?;
        let quedo = self.chip.fijar_modo(&self.usb, &modo)?;
        let mut i = self.interno.tomar();
        i.modo = quedo;
        let (dtr, rts) = (i.dtr, i.rts);
        drop(i);
        // Con RTS/CTS el chip maneja RTS; al salir, vuelve a como estaba.
        if quedo.flujo != Flujo::RtsCts {
            self.chip.dtr_rts(&self.usb, dtr, rts)?;
        }
        Ok(quedo)
    }

    fn escribir(&self, datos: &[u8], plazo_ms: u32) -> Result<(), Fallo> {
        self.vivo()?;
        if datos.is_empty() {
            return Ok(());
        }
        let plazo_ms = plazo_ms.max(PLAZO_ESCRITURA_MINIMO_MS);
        let marco = self.chip.enmarcar(datos);
        let mut resto = marco.as_deref().unwrap_or(datos);
        let mut esperado_ms = 0;
        while !resto.is_empty() {
            let cabe = match self.chip.sitio(&self.usb)? {
                None => resto.len(),
                Some(0) => {
                    if esperado_ms >= plazo_ms {
                        return Err(Fallo::plazo("que el chip haga sitio para escribir"));
                    }
                    espera::pausa_ms(2);
                    esperado_ms += 2;
                    continue;
                }
                Some(n) => n.min(resto.len()),
            };
            let (ahora, despues) = resto.split_at(cabe);
            let propio = self.chip.enmarcar_trozo(ahora);
            let ahora = propio.as_deref().unwrap_or(ahora);
            self.salida.escribir(&self.usb, &self.avisos, ahora, self.chip.cierra_con_vacio(), plazo_ms)?;
            resto = despues;
        }
        Ok(())
    }

    fn leer(&self, destino: &mut [u8], plazo_ms: u32) -> Result<usize, Fallo> {
        self.vivo()?;
        self.entrada.leer(destino, plazo_ms)
    }

    fn drenar(&self, plazo_ms: u32) -> Result<(), Fallo> {
        self.vivo()?;
        let hasta = u64::from(plazo_ms) * 1000;
        let mut fallo = None;
        let listo = espera::hasta(hasta, || {
            let recibido = self.interno.tomar().recibido;
            match self.chip.transmisor_vacio(&self.usb, &recibido) {
                // El chip que no lo dice ya aceptó los datos: no hay más que esperar.
                Ok(v) => v.unwrap_or(true),
                Err(f) => {
                    fallo = Some(f);
                    true
                }
            }
        });
        match (fallo, listo) {
            (Some(f), _) => Err(f),
            (None, false) => Err(Fallo::plazo("vaciar el transmisor")),
            (None, true) => Ok(()),
        }
    }

    fn vaciar(&self, entrada: bool, salida: bool) -> Result<(), Fallo> {
        self.vivo()?;
        self.chip.vaciar(&self.usb, entrada, salida)?;
        if entrada {
            self.entrada.vaciar();
        }
        Ok(())
    }

    fn fijar_dtr_rts(&self, dtr: bool, rts: bool) -> Result<(), Fallo> {
        self.vivo()?;
        self.chip.dtr_rts(&self.usb, dtr, rts)?;
        let mut i = self.interno.tomar();
        (i.dtr, i.rts) = (dtr, rts);
        Ok(())
    }

    fn lineas(&self) -> Result<LineasSerie, Fallo> {
        self.vivo()?;
        let recibido = self.interno.tomar().recibido;
        self.chip.lineas(&self.usb, &recibido)
    }

    fn corte(&self, ms: u32) -> Result<(), Fallo> {
        self.vivo()?;
        self.chip.corte(&self.usb, true)?;
        espera::pausa_ms(u64::from(ms.min(MAX_CORTE_MS)));
        self.chip.corte(&self.usb, false)
    }

    fn errores(&self) -> ErroresSerie {
        // En este orden: `perdidos` toma el cerrojo de la entrada, que al atender
        // toma el de `interno`.
        let perdidos = self.entrada.perdidos();
        let mut e = self.interno.tomar().recibido.errores;
        e.desborde = e.desborde.saturating_add(perdidos);
        e
    }

    fn rs485(&self, modo: Option<Rs485>) -> Result<(), Fallo> {
        self.vivo()?;
        self.chip.rs485(&self.usb, modo)
    }

    fn latencia(&self, ms: u8) -> Result<(), Fallo> {
        self.vivo()?;
        self.chip.latencia(&self.usb, ms)
    }

    fn modo_bits(&self, modo: ModoBits, salidas: u8) -> Result<(), Fallo> {
        self.vivo()?;
        self.chip.modo_bits(&self.usb, modo, salidas)
    }

    fn leer_pines(&self) -> Result<u32, Fallo> {
        self.vivo()?;
        self.chip.leer_pines(&self.usb)
    }

    fn escribir_pines(&self, mascara: u32, valores: u32) -> Result<(), Fallo> {
        self.vivo()?;
        self.chip.escribir_pines(&self.usb, mascara, valores)
    }

    fn eeprom_leer(&self) -> Result<Vec<u8>, Fallo> {
        self.vivo()?;
        self.chip.eeprom_leer(&self.usb)
    }

    fn eeprom_escribir(&self, datos: &[u8]) -> Result<(), Fallo> {
        self.vivo()?;
        self.chip.eeprom_escribir(&self.usb, datos)
    }
}

/// El controlador de un adaptador serie USB.
pub struct ControladorSerie {
    usb: Arc<Usb>,
    puertos: Vec<(String, Arc<Puerto>)>,
    avisos: Avisos,
    diario: Diario,
    nombre: String,
    retirado: Arc<AtomicBool>,
}

/// Arma el controlador: un puerto por cada `(lugar, chip, puntos)`.
pub fn armar(
    usb: Arc<Usb>,
    avisos: Avisos,
    mut diario: Diario,
    nombre: String,
    puertos: Vec<(String, Box<dyn Chip>, Puntos)>,
) -> Result<Box<dyn ControladorPeriferico>, Fallo> {
    if puertos.is_empty() || puertos.len() > MAX_PUERTOS {
        return Err(Fallo::protocolo(format!("{}: {} puertos serie", nombre, puertos.len())));
    }
    let retirado = Arc::new(AtomicBool::new(false));
    let mut armados = Vec::with_capacity(puertos.len());
    for (i, (lugar, chip, p)) in puertos.into_iter().enumerate() {
        let base = i as u32 * POR_PUERTO;
        let (otra_entrada, otra_salida) = chip.alternos();
        let largo = chip.largo_de_escritura();
        let puerto = Puerto {
            usb: Arc::clone(&usb),
            chip,
            entrada: Entrada::nueva(p.entrada, p.largo_entrada, base + DATOS, 2).con_alterno(otra_entrada),
            salida: Salida::nueva(p.salida, largo, base + ESCRITURA).con_alterno(otra_salida),
            estado: p.estado.map(|(punto, largo)| Entrada::nueva(punto, largo, base + ESTADO, 1)),
            avisos: avisos.duplicar()?,
            interno: Mutex::new(Interno {
                modo: ModoSerial::default(),
                dtr: false,
                rts: false,
                abierto: false,
                recibido: Recibido::default(),
            }),
            retirado: Arc::clone(&retirado),
        };
        armados.push((lugar, Arc::new(puerto)));
    }
    usb.aparato().avisar_retiro(&avisos, RETIRO)?;
    diario.anotar(format!("{}: {} puerto(s) serie", nombre, armados.len()));
    Ok(Box::new(ControladorSerie { usb, puertos: armados, avisos, diario, nombre, retirado }))
}

impl Comun for ControladorSerie {
    fn describir(&self) -> String {
        let mut t = self.nombre.clone();
        for (lugar, p) in &self.puertos {
            let (abierto, m, e) = {
                let i = p.interno.tomar();
                (i.abierto, i.modo, i.recibido.errores)
            };
            let info = p.chip.info();
            t.push_str(&format!(
                "\n  puerto {}: {}; {}; {} baudios, {} bits, {:?}, paradas {:?}, flujo {:?}; errores {} de trama, {} de paridad, {} perdidos",
                lugar,
                info.chip,
                if abierto { "abierto" } else { "cerrado" },
                m.baudios,
                m.bits,
                m.paridad,
                m.paradas,
                m.flujo,
                e.trama,
                e.paridad,
                e.desborde.saturating_add(p.entrada.perdidos()),
            ));
        }
        t
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.retirado.load(Ordering::Acquire) || self.usb.aparato().ausente()
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        for (_, p) in &self.puertos {
            p.parar_lectura();
        }
        if let Err(f) = self.usb.aparato().suspender(false) {
            notas.push(format!("no se pudo suspender el puerto USB: {}", f));
        }
        notas.push(String::from("lecturas detenidas"));
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.usb.aparato().reanudar()?;
        for (lugar, p) in &self.puertos {
            p.restaurar().map_err(|f| f.en(&format!("volver a programar el puerto {}", lugar)))?;
        }
        Ok(Reanudacion::default())
    }
}

impl ControladorPeriferico for ControladorSerie {
    fn funciones(&mut self) -> Vec<(String, Funcion)> {
        self.puertos.iter().map(|(l, p)| (l.clone(), Funcion::Serie(Arc::clone(p) as Arc<dyn PuertoSerial>))).collect()
    }

    fn atender(&mut self, numero: u32, paquete: &Paquete) -> Vec<controlador::familias::periferico::CambioPeriferico> {
        if numero == RETIRO {
            self.retirado.store(true, Ordering::Release);
            for (_, p) in &self.puertos {
                p.parar_lectura();
            }
            return Vec::new();
        }
        let Some((_, p)) = self.puertos.get((numero / POR_PUERTO) as usize) else { return Vec::new() };
        let id = paquete.datos[0];
        match numero % POR_PUERTO {
            DATOS => {
                let mut ajenos = Vec::new();
                p.entrada.atender(&p.usb, &self.avisos, id, |d| ajenos = p.chip.repartir(d, &mut p.interno.tomar().recibido));
                for (otro, datos) in ajenos {
                    if let Some((_, q)) = self.puertos.get(otro) {
                        q.entrada.meter(datos);
                    }
                }
            }
            ESCRITURA => p.salida.atender(&p.usb, id),
            ESTADO => {
                if let Some(e) = &p.estado {
                    e.atender(&p.usb, &self.avisos, id, |d| {
                        p.chip.estado(d, &mut p.interno.tomar().recibido);
                        d.clear();
                    });
                }
            }
            _ => {}
        }
        Vec::new()
    }
}

impl Drop for ControladorSerie {
    fn drop(&mut self) {
        for (_, p) in &self.puertos {
            p.cerrar();
        }
        // Los clientes que todavía tengan un puerto reciben `Ausente`.
        self.retirado.store(true, Ordering::Release);
    }
}
