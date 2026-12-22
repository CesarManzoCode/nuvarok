//! Lo que se manda a la gráfica: la aceleración 2D, los espacios y trabajos de
//! los clientes (`dibujo`) y las comprobaciones que cada parte trae.

use alloc::format;
use alloc::string::String;

use biblioteca::Error;

use super::Servicio;
use super::enlace::{SinMotores, falta};
use super::peticiones::Fallo;
use crate::aceleracion::{Equipo as EquipoAcel, Filtro, Imagen, Rect};
use crate::dibujo::Cuadro;
use crate::interfaz::{Motor, R, Valla};
use crate::protocolo::{CuerpoCopia, Rectangulo, motor, operacion, parte, permiso};

/// Plazo de las esperas que hace el servicio por una operación propia.
const PLAZO_US: u64 = 2_000_000;

pub fn motor_de(m: u32) -> Result<Motor, Fallo> {
    match m {
        motor::GRAFICOS => Ok(Motor::Graficos),
        motor::COMPUTO => Ok(Motor::Computo),
        motor::COPIAS => Ok(Motor::Copias),
        _ => Err(Fallo::argumento(format!("motor {} desconocido", m))),
    }
}

fn rect(r: &Rectangulo) -> Rect {
    Rect { x: r.x.min(i32::MAX as u32) as i32, y: r.y.min(i32::MAX as u32) as i32, ancho: r.ancho, alto: r.alto }
}

fn linea(salida: &mut String, parte: &str, nombre: &str, r: &R<String>) {
    match r {
        Ok(d) => salida.push_str(&format!("{} · {} · bien: {}\n", parte, nombre, d)),
        Err(e) => salida.push_str(&format!("{} · {} · FALLO: {}\n", parte, nombre, e)),
    }
}

impl Servicio {
    // --- Aceleración ---------------------------------------------------------------------

    /// Hace una operación 2D entre superficies de la conexión; devuelve su valla.
    pub fn acelerar(&mut self, clave: u64, op: u32, c: CuerpoCopia) -> Result<Valla, Fallo> {
        let destino = self.superficie(clave, c.destino)?;
        let (destino_bufer, destino_gpu) = (destino.almacen.bufer(), destino.gpu());
        let origen = match op {
            operacion::LLENAR => None,
            _ => {
                let s = self.superficie(clave, c.origen)?;
                Some((s.almacen.bufer(), s.gpu()))
            }
        };
        let e = self.equipo.as_mut().ok_or_else(|| Fallo::from(falta("la gráfica")))?;
        let acel = e.aceleracion.as_mut().ok_or_else(|| Fallo::from(falta("la aceleración")))?;
        let equipo = EquipoAcel {
            anillos: match &e.motores {
                Some(m) => m,
                None => &SinMotores,
            },
            memoria: &e.memorias,
        };
        let destino = Imagen::de(&*destino_bufer, &destino_gpu)?;
        let valla = match (op, &origen) {
            (operacion::LLENAR, _) => acel.llenar(&equipo, destino, rect(&c.rect_destino), c.color)?,
            (_, Some((bufer, superficie))) => {
                let origen = Imagen::de(&**bufer, superficie)?;
                let (x, y) = (rect(&c.rect_destino).x, rect(&c.rect_destino).y);
                let desde = rect(&c.rect_origen);
                match op {
                    operacion::COPIAR => acel.copiar(&equipo, destino, x, y, origen, desde)?,
                    operacion::MEZCLAR => acel.mezclar(&equipo, destino, x, y, origen, desde, c.alfa.min(255) as u8)?,
                    operacion::CONVERTIR => acel.convertir(&equipo, destino, x, y, origen, desde)?,
                    operacion::ESCALAR => {
                        let filtro = if c.color == 1 { Filtro::Bilineal } else { Filtro::Vecino };
                        acel.escalar(&equipo, destino, rect(&c.rect_destino), origen, desde, filtro)?
                    }
                    _ => return Err(Fallo::argumento(format!("operación 2D {} desconocida", op))),
                }
            }
            _ => return Err(Fallo::argumento(format!("la operación {} necesita un origen", op))),
        };
        Ok(valla)
    }

    pub fn esperar_valla(&mut self, m: u32, valla: u64, plazo_ms: u64) -> Result<(), Fallo> {
        let plazo = plazo_ms.clamp(1, 10_000) * 1000;
        let e = self.equipo.as_mut().ok_or_else(|| Fallo::from(falta("la gráfica")))?;
        let anillos: &dyn crate::aceleracion::Anillos = match &e.motores {
            Some(x) => x,
            None => &SinMotores,
        };
        if m == 0 {
            let acel = e.aceleracion.as_mut().ok_or_else(|| Fallo::from(falta("la aceleración")))?;
            let equipo = EquipoAcel { anillos, memoria: &e.memorias };
            return Ok(acel.esperar(&equipo, Valla(valla), plazo)?);
        }
        let anillo = anillos.anillo(motor_de(m)?).ok_or_else(|| Fallo::from(falta("el anillo pedido")))?;
        Ok(anillo.esperar(Valla(valla), plazo)?)
    }

    /// Antes de soltar memoria: que nada de lo mandado siga usándola.
    pub fn terminar_aceleracion(&mut self) {
        let Some(e) = self.equipo.as_mut() else { return };
        let Some(acel) = e.aceleracion.as_mut() else { return };
        let equipo = EquipoAcel {
            anillos: match &e.motores {
                Some(m) => m,
                None => &SinMotores,
            },
            memoria: &e.memorias,
        };
        let fallo = acel.esperar(&equipo, Valla(u64::MAX), PLAZO_US).err();
        if let Some(f) = fallo {
            self.anotar(format!("FALLO al terminar la aceleración: {}", f));
        }
    }

    // --- Espacios y trabajos de clientes -------------------------------------------------

    /// El cliente de `dibujo` de la conexión; lo abre la primera vez.
    fn cliente_dibujo(&mut self, clave: u64) -> Result<u32, Fallo> {
        let i = self
            .conexiones
            .iter()
            .position(|c| c.clave == clave)
            .ok_or_else(|| Fallo::nuevo(Error::NoEncontrado, String::from("la conexión ya no está")))?;
        if let Some(id) = self.conexiones[i].dibujo {
            return Ok(id);
        }
        let e = self.equipo.as_mut().ok_or_else(|| Fallo::from(falta("la gráfica")))?;
        let (Some(d), Some(m)) = (e.dibujo.as_mut(), e.motores.as_ref()) else {
            return Err(falta("el dibujo").into());
        };
        let id = d.abrir(m, &e.memorias)?;
        self.conexiones[i].dibujo = Some(id);
        Ok(id)
    }

    pub fn mapear(&mut self, clave: u64, superficie: u32, direccion: u64, permisos: u64) -> Result<(), Fallo> {
        let bufer = self.superficie(clave, superficie)?.almacen.bufer();
        let id = self.cliente_dibujo(clave)?;
        let d = self.equipo.as_mut().and_then(|e| e.dibujo.as_mut()).ok_or_else(|| Fallo::from(falta("el dibujo")))?;
        Ok(d.mapear(id, direccion, bufer, permisos & permiso::ESCRIBIR != 0, permisos & permiso::EJECUTAR != 0)?)
    }

    pub fn desmapear(&mut self, clave: u64, direccion: u64) -> Result<(), Fallo> {
        let id = self.cliente_dibujo(clave)?;
        let e = self.equipo.as_mut().ok_or_else(|| Fallo::from(falta("la gráfica")))?;
        let (Some(d), Some(m)) = (e.dibujo.as_mut(), e.motores.as_ref()) else {
            return Err(falta("el dibujo").into());
        };
        Ok(d.desmapear(m, id, direccion)?)
    }

    pub fn ordenar(&mut self, clave: u64, m: u32, palabras: &[u32]) -> Result<u64, Fallo> {
        let motor = motor_de(m)?;
        let id = self.cliente_dibujo(clave)?;
        let e = self.equipo.as_mut().ok_or_else(|| Fallo::from(falta("la gráfica")))?;
        let (Some(d), Some(m)) = (e.dibujo.as_mut(), e.motores.as_ref()) else {
            return Err(falta("el dibujo").into());
        };
        let trabajo = d.ordenar(m, &e.memorias, id, motor, palabras)?;
        self.anotar_trabajo(clave, trabajo);
        Ok(trabajo)
    }

    pub fn dibujar(&mut self, clave: u64, cuadro: &Cuadro) -> Result<u64, Fallo> {
        let id = self.cliente_dibujo(clave)?;
        let e = self.equipo.as_mut().ok_or_else(|| Fallo::from(falta("la gráfica")))?;
        let (Some(d), Some(m)) = (e.dibujo.as_mut(), e.motores.as_ref()) else {
            return Err(falta("el dibujo").into());
        };
        let trabajo = d.dibujar_cliente(m, &e.memorias, id, cuadro)?;
        self.anotar_trabajo(clave, trabajo);
        Ok(trabajo)
    }

    fn anotar_trabajo(&mut self, clave: u64, trabajo: u64) {
        // Se recuerdan tantos como los resultados que guarda `dibujo`.
        const RECORDADOS: usize = 256;
        if let Some(c) = self.conexiones.iter_mut().find(|c| c.clave == clave) {
            if c.trabajos.len() >= RECORDADOS {
                c.trabajos.remove(0);
            }
            c.trabajos.push(trabajo);
        }
    }

    pub fn esperar_trabajo(&mut self, clave: u64, trabajo: u64) -> Result<(), Fallo> {
        if !self.conexiones.iter().any(|c| c.clave == clave && c.trabajos.contains(&trabajo)) {
            return Err(Fallo::argumento(format!("la conexión no mandó el trabajo {}", trabajo)));
        }
        let e = self.equipo.as_mut().ok_or_else(|| Fallo::from(falta("la gráfica")))?;
        let (Some(d), Some(m)) = (e.dibujo.as_mut(), e.motores.as_ref()) else {
            return Err(falta("el dibujo").into());
        };
        Ok(d.esperar(m, trabajo)?)
    }

    pub fn cerrar_dibujo(&mut self, id: u32) {
        let Some(e) = self.equipo.as_mut() else { return };
        let (Some(d), Some(m)) = (e.dibujo.as_mut(), e.motores.as_ref()) else { return };
        let fallo = d.cerrar(m, id).err();
        if let Some(f) = fallo {
            self.anotar(format!("FALLO al cerrar un espacio de cliente: {}", f));
        }
    }

    // --- Comprobaciones de las partes ----------------------------------------------------

    pub fn probar(&mut self, cual: u64) -> String {
        let mut s = String::new();
        let quiere = |p: u64| cual == parte::TODAS || cual == p;
        if quiere(parte::EDID) {
            linea(&mut s, "edid", "datos del monitor, tiempos y paquetes", &crate::edid::probar());
        }
        let Some(e) = self.equipo.as_mut() else {
            linea(&mut s, "video", "disponibilidad", &Err(falta("la gráfica")));
            return s;
        };
        if quiere(parte::ATOM) {
            for (nombre, r) in crate::atom::probar(&e.bios) {
                linea(&mut s, "atom", &nombre, &r);
            }
        }
        if quiere(parte::GPU) {
            match &e.motores {
                Some(m) => {
                    for (nombre, r) in crate::gpu::probar(m, &e.memorias) {
                        linea(&mut s, "gpu", &nombre, &r);
                    }
                }
                None => linea(&mut s, "gpu", "disponibilidad", &Err(falta("el motor gráfico"))),
            }
        }
        if quiere(parte::ACELERACION) {
            match &e.motores {
                Some(m) => {
                    for (nombre, r) in crate::aceleracion::probar(m, &e.memorias) {
                        linea(&mut s, "aceleración", &nombre, &r);
                    }
                }
                None => linea(&mut s, "aceleración", "disponibilidad", &Err(falta("el motor gráfico"))),
            }
        }
        if quiere(parte::DIBUJO) {
            match (e.dibujo.as_mut(), e.motores.as_ref()) {
                (Some(d), Some(m)) => {
                    for (nombre, r) in crate::dibujo::probar(d, m, &e.memorias) {
                        linea(&mut s, "dibujo", &nombre, &r);
                    }
                }
                _ => linea(&mut s, "dibujo", "disponibilidad", &Err(falta("el dibujo"))),
            }
        }
        if cual > parte::DIBUJO {
            s.push_str(&format!("video · parte {} · FALLO: no existe\n", cual));
        }
        // La última: apaga la imagen unos segundos.
        if quiere(parte::PANTALLA) {
            self.probar_pantalla(&mut s);
        }
        s
    }

    fn probar_pantalla(&mut self, salida: &mut String) {
        // Las comprobaciones cambian de modo: el audio se apaga antes.
        self.apagar_audio();
        let mut tocada = false;
        match self.equipo.as_mut() {
            Some(e) => match (e.pantalla.as_mut(), e.atom.as_mut()) {
                (Some(p), Some(atom)) => {
                    tocada = true;
                    for (nombre, r) in p.probar(&*e.regs, atom, &e.memorias) {
                        linea(salida, "pantalla", &nombre, &r);
                    }
                }
                _ => linea(salida, "pantalla", "disponibilidad", &Err(falta("la pantalla"))),
            },
            None => linea(salida, "pantalla", "disponibilidad", &Err(falta("la gráfica"))),
        }
        if tocada {
            self.tras_probar_pantalla();
        } else {
            self.encender_audio();
        }
    }
}
