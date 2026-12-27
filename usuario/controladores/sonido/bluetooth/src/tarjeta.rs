//! El anillo de cada flujo es de cuentas: el PCM va directo al servicio, que lo
//! guarda y avisa cuánto salió.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::{Paquete, modo_espera, senales};
use biblioteca::tiempo::{Duracion, plazo_en};
use biblioteca::{Canal, Error};
use controlador::familias::Comun;
use controlador::familias::sonido::{
    Destino, Enlace, FlujoAbierto, Formato, FRECUENCIAS, Modo, Novedad, PedidoFlujo, Posicion, Presencia,
    PROFUNDIDADES, Punto, Reanudacion, Sentido, TarjetaSonido, TipoPunto,
};
use controlador::modulo::Diario;
use controlador::{Avisos, Fallo};
use puente_bluetooth::sonido::{ANILLO_US, Punto as Remoto, aviso, clase, pedido};
use puente_bluetooth::{Lector, MAX_DATOS, Mensaje, leer_respuesta};

const AVISO_CANAL: u32 = 1;
const PLAZO: Duracion = Duracion::desde_s(2);
const PLAZO_PUNTOS: Duracion = Duracion::desde_s(4);
const MAX_POR_VUELTA: usize = 64;
/// Captura que se guarda como mucho.
const MAX_CAPTURA: usize = 256 * 1024;

struct Flujo {
    /// El punto del servicio.
    remoto: u32,
    sentido: Sentido,
    formato: Formato,
    anillo: usize,
    escritos: u64,
    /// Lo que el servicio dice que salió desde que se abrió.
    salidos: u64,
    /// Lo que se tiró al detener: cuenta como salido.
    tirados: u64,
    vacios: u64,
    corriendo: bool,
    captura: Vec<u8>,
    pisados: u64,
    capturados: u64,
    averia: Option<String>,
}

impl Flujo {
    fn reproducidos(&self) -> u64 {
        self.salidos.saturating_add(self.tirados).min(self.escritos)
    }

    fn libres(&self) -> usize {
        let ocupados = self.escritos.saturating_sub(self.reproducidos()) as usize;
        let cuadro = self.formato.bytes_cuadro().max(1);
        self.anillo.saturating_sub(ocupados) / cuadro * cuadro
    }

    /// El servicio tira lo pendiente al detener.
    fn tirar(&mut self) {
        self.tirados = self.escritos.saturating_sub(self.salidos);
    }
}

pub struct Tarjeta {
    canal: Canal,
    avisos: Avisos,
    diario: Diario,
    /// Con el número local, que no se reutiliza.
    puntos: BTreeMap<u32, Remoto>,
    siguiente_punto: u32,
    flujos: BTreeMap<u32, Flujo>,
    siguiente_flujo: u32,
    ausente: bool,
}

fn convertir(id: u32, p: &Remoto) -> Punto {
    let tipo = match (p.entrada, p.clase) {
        (false, clase::ALTAVOZ) => TipoPunto::Altavoz,
        (false, clase::LINEA) => TipoPunto::Linea,
        (false, _) => TipoPunto::Auriculares,
        (true, clase::MICROFONO) => TipoPunto::Microfono,
        (true, _) => TipoPunto::EntradaLinea,
    };
    let indice = |lista: &[u32], v: u32| lista.iter().position(|&x| x == v).map_or(0, |i| 1u32 << i);
    Punto {
        id,
        sentido: if p.entrada { Sentido::Entrada } else { Sentido::Salida },
        tipo,
        nombre: p.nombre.clone(),
        presencia: Presencia::Conectado,
        utilizable: true,
        detalle: p.detalle.clone(),
        modos: Vec::from([Modo {
            canales: p.canales.into(),
            frecuencias: indice(&FRECUENCIAS, p.frecuencia),
            profundidades: indice(&PROFUNDIDADES, 16),
        }]),
        latencia_us: p.latencia_us,
        // Lo que entra ya viene al volumen que puso quien lo manda.
        volumen_inicial: p.entrada.then_some(100),
        volumen_software: !p.volumen_propio,
        ..Punto::default()
    }
}

impl Tarjeta {
    pub fn armar(canal: Canal, avisos: Avisos, diario: Diario) -> Result<Tarjeta, Fallo> {
        let mut t = Tarjeta {
            canal,
            avisos,
            diario,
            puntos: BTreeMap::new(),
            siguiente_punto: 0,
            flujos: BTreeMap::new(),
            siguiente_flujo: 0,
            ausente: false,
        };
        // Lo primero que dice el servicio son sus puntos.
        let m = t.canal.esperar_mensaje(plazo_en(PLAZO_PUNTOS)).map_err(|e| Fallo::sistema("esperar los puntos del aparato", e))?;
        t.mensaje(&m.datos);
        if t.puntos.is_empty() {
            return Err(Fallo::protocolo("el servicio de Bluetooth no dio ningún punto de audio"));
        }
        let lista: Vec<String> = t.puntos.values().map(|p| format!("{}: {}", p.nombre, p.detalle)).collect();
        for l in lista {
            t.diario.anotar(l);
        }
        t.avisos.observar(AVISO_CANAL, &t.canal, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL)?;
        Ok(t)
    }

    fn perder(&mut self) {
        self.ausente = true;
        self.avisos.cancelar(AVISO_CANAL);
    }

    /// Un mensaje que nadie pidió.
    fn mensaje(&mut self, datos: &[u8]) -> Option<Novedad> {
        let mut l = Lector::nuevo(datos);
        match l.u32()? {
            aviso::PUNTOS => {
                let n = l.u8()?;
                let nuevos: Vec<Remoto> = (0..n).map_while(|_| Remoto::leer(&mut l)).collect();
                // Los que siguen iguales en lo que no cambia conservan su número.
                let mut quedan = BTreeMap::new();
                for p in nuevos {
                    let viejo = self
                        .puntos
                        .iter()
                        .find(|(_, v)| v.id == p.id && v.frecuencia == p.frecuencia && v.canales == p.canales)
                        .map(|(&i, _)| i);
                    let i = viejo.unwrap_or_else(|| {
                        self.siguiente_punto = self.siguiente_punto.saturating_add(1);
                        self.siguiente_punto
                    });
                    quedan.insert(i, p);
                }
                for f in self.flujos.values_mut() {
                    if !quedan.values().any(|p| p.id == f.remoto) {
                        f.averia = Some(String::from("el aparato ya no ofrece ese punto"));
                        f.corriendo = false;
                    }
                }
                self.puntos = quedan;
                Some(Novedad::Puntos)
            }
            aviso::POSICION => {
                let (flujo, salidos, vacios) = (l.u32()?, l.u64()?, l.u64()?);
                let f = self.flujos.get_mut(&flujo)?;
                f.salidos = salidos.max(f.salidos);
                f.vacios = vacios;
                Some(Novedad::Flujo(flujo))
            }
            aviso::CAPTURA => {
                let flujo = l.u32()?;
                let f = self.flujos.get_mut(&flujo)?;
                let pcm = l.resto();
                f.capturados = f.capturados.saturating_add(pcm.len() as u64);
                if f.captura.len().saturating_add(pcm.len()) > MAX_CAPTURA {
                    f.pisados = f.pisados.saturating_add(pcm.len() as u64);
                } else {
                    f.captura.extend_from_slice(pcm);
                }
                Some(Novedad::Flujo(flujo))
            }
            aviso::AVERIA => {
                let flujo = l.u32()?;
                let texto = puente_bluetooth::texto(&mut l)?;
                let f = self.flujos.get_mut(&flujo)?;
                f.averia = Some(texto);
                f.corriendo = false;
                Some(Novedad::Flujo(flujo))
            }
            _ => None,
        }
    }

    fn llamar(&mut self, m: Mensaje, que: &str) -> Result<Vec<u8>, Fallo> {
        if self.ausente {
            return Err(Fallo::ausente(que));
        }
        let r = self.canal.llamar(&m.0, plazo_en(PLAZO)).map_err(|e| {
            if e == Error::ParCerrado {
                self.perder();
            }
            Fallo::sistema(que, e)
        })?;
        leer_respuesta(&r.datos).map(<[u8]>::to_vec).map_err(|t| Fallo::protocolo(format!("{que}: {t}")))
    }

    /// Una orden sobre un flujo; si falla, se anota.
    fn ordenar(&mut self, orden: u32, flujo: u32, que: &str) -> Result<(), Fallo> {
        let r = self.llamar(Mensaje::nuevo(orden).u32(flujo), que).map(drop);
        if let Err(f) = &r {
            self.diario.avisar(format!("{f}"));
        }
        r
    }
}

impl Comun for Tarjeta {
    fn describir(&self) -> String {
        let puntos: Vec<String> = self.puntos.values().map(|p| format!("{} ({})", p.nombre, p.detalle)).collect();
        format!("audio por Bluetooth: {}", puntos.join(", "))
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    fn suspender(&mut self) -> Vec<String> {
        for f in self.flujos.values_mut() {
            f.tirar();
        }
        match self.llamar(Mensaje::nuevo(pedido::SUSPENDER), "suspender el audio") {
            Ok(_) => Vec::new(),
            Err(f) => Vec::from([format!("{f}")]),
        }
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.llamar(Mensaje::nuevo(pedido::REANUDAR), "reanudar el audio")?;
        Ok(Reanudacion::default())
    }
}

impl TarjetaSonido for Tarjeta {
    fn puntos(&self) -> Vec<Punto> {
        self.puntos.iter().map(|(&id, p)| convertir(id, p)).collect()
    }

    fn abrir_flujo(&mut self, p: &PedidoFlujo) -> Result<FlujoAbierto, Fallo> {
        let Destino::Punto(local) = p.destino else {
            return Err(Fallo::no_soportado("un códec en un aparato de Bluetooth"));
        };
        let remoto = self.puntos.get(&local).map(|x| x.id).ok_or_else(|| Fallo::protocolo("ese punto ya no existe"))?;
        self.siguiente_flujo = self.siguiente_flujo.saturating_add(1);
        let flujo = self.siguiente_flujo;
        let f = p.formato;
        let m = Mensaje::nuevo(pedido::ABRIR)
            .u32(flujo)
            .u32(remoto)
            .u32(f.frecuencia)
            .u8(f.bits as u8)
            .u8(f.canales as u8);
        let r = self.llamar(m, "abrir el flujo")?;
        let mut l = Lector::nuevo(&r);
        let (Some(adelanto_us), Some(_)) = (l.u32(), l.u32()) else {
            return Err(Fallo::protocolo("respuesta cortada al abrir el flujo"));
        };
        let cuadros = u64::from(f.frecuencia).saturating_mul(ANILLO_US) / 1_000_000;
        self.flujos.insert(
            flujo,
            Flujo {
                remoto,
                sentido: p.sentido,
                formato: f,
                anillo: (cuadros as usize).saturating_mul(f.bytes_cuadro()),
                escritos: 0,
                salidos: 0,
                tirados: 0,
                vacios: 0,
                corriendo: false,
                captura: Vec::new(),
                pisados: 0,
                capturados: 0,
                averia: None,
            },
        );
        // La latencia del aparato ya va en su punto.
        Ok(FlujoAbierto { flujo, enlace: Enlace { formato: f, ..Enlace::default() }, adelanto_us, latencia_us: 0 })
    }

    fn escribir(&mut self, flujo: u32, datos: &[u8]) -> usize {
        let Some(f) = self.flujos.get_mut(&flujo) else { return 0 };
        if f.sentido != Sentido::Salida || f.averia.is_some() || self.ausente {
            return 0;
        }
        let cuadro = f.formato.bytes_cuadro().max(1);
        let cabe = datos.len().min(f.libres()) / cuadro * cuadro;
        let mut hecho = 0;
        for parte in datos[..cabe].chunks(MAX_DATOS / cuadro * cuadro) {
            let m = Mensaje::nuevo(pedido::DATOS).u32(flujo).resto(parte);
            if self.canal.responder(0, &m.0).is_err() {
                break;
            }
            hecho += parte.len();
        }
        f.escritos = f.escritos.saturating_add(hecho as u64);
        hecho
    }

    fn leer(&mut self, flujo: u32, destino: &mut Vec<u8>) -> u64 {
        let Some(f) = self.flujos.get_mut(&flujo) else { return 0 };
        let cuadro = f.formato.bytes_cuadro().max(1);
        let hay = f.captura.len() / cuadro * cuadro;
        destino.extend(f.captura.drain(..hay));
        core::mem::take(&mut f.pisados)
    }

    fn iniciar(&mut self, flujo: u32) -> Result<(), Fallo> {
        if self.flujos.get(&flujo).is_some_and(|f| f.corriendo) {
            return Ok(());
        }
        self.ordenar(pedido::INICIAR, flujo, "iniciar el audio")?;
        if let Some(f) = self.flujos.get_mut(&flujo) {
            f.corriendo = true;
        }
        Ok(())
    }

    fn detener(&mut self, flujo: u32) {
        let Some(f) = self.flujos.get_mut(&flujo) else { return };
        f.corriendo = false;
        f.tirar();
        let _ = self.ordenar(pedido::DETENER, flujo, "detener el audio");
    }

    fn avanzar(&mut self, flujo: u32) -> Result<Posicion, Fallo> {
        let f = self.flujos.get(&flujo).ok_or_else(|| Fallo::protocolo("ese flujo no está abierto"))?;
        if let Some(t) = &f.averia {
            return Err(Fallo::protocolo(t.clone()));
        }
        if self.ausente {
            return Err(Fallo::ausente("el aparato de audio"));
        }
        let captura = f.sentido == Sentido::Entrada;
        Ok(Posicion {
            reproducidos: if captura { f.capturados } else { f.reproducidos() },
            escritos: if captura { f.capturados } else { f.escritos },
            libres: if captura { 0 } else { f.libres() },
            corriendo: f.corriendo,
            en_espera: false,
            vacios: f.vacios,
        })
    }

    fn cerrar_flujo(&mut self, flujo: u32) {
        if self.flujos.remove(&flujo).is_some() {
            let _ = self.ordenar(pedido::CERRAR, flujo, "cerrar el audio");
        }
    }

    fn fijar_volumen(&mut self, punto: u32, volumen: u32, silencio: bool) -> Result<Option<i32>, Fallo> {
        let remoto = self.puntos.get(&punto).map(|p| p.id).ok_or_else(|| Fallo::protocolo("ese punto ya no existe"))?;
        let m = Mensaje::nuevo(pedido::VOLUMEN).u32(remoto).u8(volumen.min(100) as u8).u8(u8::from(silencio));
        self.llamar(m, "poner el volumen")?;
        Ok(None)
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Vec<Novedad> {
        let mut novedades = Vec::new();
        if numero != AVISO_CANAL {
            return novedades;
        }
        for _ in 0..MAX_POR_VUELTA {
            match self.canal.leer() {
                Ok(m) => {
                    if let Some(n) = self.mensaje(&m.datos)
                        && !novedades.contains(&n)
                    {
                        novedades.push(n);
                    }
                }
                Err(Error::DebeEsperar) => break,
                Err(e) => {
                    if e != Error::ParCerrado {
                        novedades.push(Novedad::Fallo(format!("canal con Bluetooth: {} ({:?})", e.nombre(), e)));
                    }
                    self.perder();
                    break;
                }
            }
        }
        novedades
    }

    fn continuar(&mut self) -> Vec<String> {
        // El servicio arranca solo lo que corría.
        Vec::new()
    }
}
