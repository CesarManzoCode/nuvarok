//! Lo que se manda a la gráfica: las operaciones 2D, los espacios y trabajos de
//! los clientes y las comprobaciones que trae cada módulo.

use alloc::format;
use alloc::string::String;

use biblioteca::Error;
use controlador::familias::video::{Comprobacion, EstadoTrabajo, Operacion2d, Parte, Que2d, Zona2d};

use super::Servicio;
use super::graficas::Activo;
use super::peticiones::Fallo;
use crate::dibujo::Cuadro;
use crate::interfaz::Motor;
use crate::protocolo::{CuerpoCopia, Rectangulo, motor, operacion, parte, permiso};

pub fn motor_de(m: u32) -> Result<Motor, Fallo> {
    match m {
        motor::GRAFICOS => Ok(Motor::Graficos),
        motor::COMPUTO => Ok(Motor::Computo),
        motor::COPIAS => Ok(Motor::Copias),
        _ => Err(Fallo::argumento(format!("motor {} desconocido", m))),
    }
}

fn zona(r: &Rectangulo) -> Zona2d {
    Zona2d { x: r.x, y: r.y, ancho: r.ancho, alto: r.alto }
}

fn linea<E: core::fmt::Display>(salida: &mut String, parte: &str, nombre: &str, r: &Result<String, E>) {
    match r {
        Ok(d) => salida.push_str(&format!("{} · {} · bien: {}\n", parte, nombre, d)),
        Err(e) => salida.push_str(&format!("{} · {} · FALLO: {}\n", parte, nombre, e)),
    }
}

fn lineas(salida: &mut String, hechas: &[Comprobacion]) {
    for c in hechas {
        linea(salida, &c.parte, &c.nombre, &c.resultado);
    }
}

impl Servicio {
    // --- Operaciones 2D ------------------------------------------------------------------

    /// Hace una operación 2D entre superficies de la conexión; devuelve su valla.
    pub fn acelerar(&mut self, clave: u64, op: u32, c: CuerpoCopia) -> Result<u64, Fallo> {
        let que = match op {
            operacion::LLENAR => Que2d::Llenar { color: c.color },
            operacion::COPIAR => Que2d::Copiar,
            operacion::MEZCLAR => Que2d::Mezclar { alfa: c.alfa.min(255) as u8 },
            operacion::CONVERTIR => Que2d::Convertir,
            operacion::ESCALAR => Que2d::Escalar { bilineal: c.color == 1 },
            _ => return Err(Fallo::argumento(format!("operación 2D {} desconocida", op))),
        };
        let (grafica, destino) = self.superficie(clave, c.destino).map(|s| (s.grafica, s.bufer))?;
        let origen = match que {
            Que2d::Llenar { .. } => 0,
            _ => self.superficie_en(clave, c.origen, grafica)?,
        };
        let pedida = Operacion2d { que, origen, destino, desde: zona(&c.rect_origen), hasta: zona(&c.rect_destino) };
        Ok(self.controlador_de(grafica)?.operar(&pedida)?)
    }

    /// Arriba de los 16 bits de `m` va la gráfica más 1, si no es la de la conexión.
    pub fn esperar_valla(&mut self, clave: u64, m: u32, valla: u64, plazo_ms: u64) -> Result<(), Fallo> {
        let plazo = plazo_ms.clamp(1, 10_000) * 1000;
        let grafica = self.grafica_pedida(clave, m >> 16);
        let m = m & 0xffff;
        // El 0 es el de las operaciones 2D.
        let motor = if m == 0 { None } else { Some(motor_de(m)?) };
        Ok(self.controlador_de(grafica)?.esperar_valla(motor, valla, plazo)?)
    }

    /// Antes de soltar memoria: que nada de lo mandado siga usándola.
    pub fn terminar_aceleracion(&mut self) {
        let Ok(c) = self.controlador() else { return };
        if let Err(f) = c.terminar() {
            self.anotar(format!("FALLO al terminar la aceleración: {}", f));
        }
    }

    // --- Espacios y trabajos de clientes -------------------------------------------------

    /// El espacio de la conexión en la gráfica; lo abre la primera vez.
    /// Devuelve la gráfica y el cliente.
    pub fn cliente_dibujo(&mut self, clave: u64) -> Result<(u32, u32), Fallo> {
        let i = self
            .conexiones
            .iter()
            .position(|c| c.clave == clave)
            .ok_or_else(|| Fallo::nuevo(Error::NoEncontrado, String::from("la conexión ya no está")))?;
        if let Some(suyo) = self.conexiones[i].dibujo {
            return Ok(suyo);
        }
        let grafica = self.grafica_de(clave);
        let id = self.controlador_de(grafica)?.abrir_cliente()?;
        self.conexiones[i].dibujo = Some((grafica, id));
        Ok((grafica, id))
    }

    pub fn abrir_espacio(&mut self, clave: u64) -> Result<(), Fallo> {
        self.cliente_dibujo(clave).map(|_| ())
    }

    pub fn cerrar_espacio(&mut self, clave: u64) -> Result<(), Fallo> {
        // Un códec es del espacio que se cierra.
        self.cerrar_codecs(clave);
        let c = self.conexiones.iter_mut().find(|c| c.clave == clave);
        let id = c.and_then(|c| {
            c.trabajos.clear();
            c.dibujo.take()
        });
        match id {
            Some((grafica, id)) => Ok(self.controlador_de(grafica)?.cerrar_cliente(id)?),
            None => Ok(()),
        }
    }

    pub fn mapear(&mut self, clave: u64, superficie: u32, direccion: u64, permisos: u64) -> Result<(), Fallo> {
        let (grafica, id) = self.cliente_dibujo(clave)?;
        let bufer = self.superficie_en(clave, superficie, grafica)?;
        let (escribir, ejecutar) = (permisos & permiso::ESCRIBIR != 0, permisos & permiso::EJECUTAR != 0);
        Ok(self.controlador_de(grafica)?.mapear(id, bufer, direccion, escribir, ejecutar)?)
    }

    pub fn desmapear(&mut self, clave: u64, direccion: u64) -> Result<(), Fallo> {
        let (grafica, id) = self.cliente_dibujo(clave)?;
        Ok(self.controlador_de(grafica)?.desmapear(id, direccion)?)
    }

    pub fn ordenar(&mut self, clave: u64, m: u32, palabras: &[u32]) -> Result<u64, Fallo> {
        let motor = motor_de(m)?;
        let (grafica, id) = self.cliente_dibujo(clave)?;
        let trabajo = self.controlador_de(grafica)?.ordenar(id, motor, palabras)?;
        self.anotar_trabajo(clave, trabajo);
        Ok(trabajo)
    }

    pub fn dibujar(&mut self, clave: u64, cuadro: &Cuadro) -> Result<u64, Fallo> {
        let (grafica, id) = self.cliente_dibujo(clave)?;
        let trabajo = self.controlador_de(grafica)?.dibujar(id, cuadro)?;
        self.anotar_trabajo(clave, trabajo);
        Ok(trabajo)
    }

    pub fn anotar_trabajo(&mut self, clave: u64, trabajo: u64) {
        // Se recuerdan tantos como los resultados que guarda un módulo.
        const RECORDADOS: usize = 256;
        if let Some(c) = self.conexiones.iter_mut().find(|c| c.clave == clave) {
            if c.trabajos.len() >= RECORDADOS {
                c.trabajos.remove(0);
            }
            c.trabajos.push(trabajo);
        }
    }

    /// Que el trabajo sea de la conexión: los de otra no se miran.
    pub fn exigir_trabajo(&self, clave: u64, trabajo: u64) -> Result<(), Fallo> {
        if self.conexiones.iter().any(|c| c.clave == clave && c.trabajos.contains(&trabajo)) {
            Ok(())
        } else {
            Err(Fallo::argumento(format!("la conexión no mandó el trabajo {}", trabajo)))
        }
    }

    pub fn esperar_trabajo(&mut self, clave: u64, trabajo: u64) -> Result<(), Fallo> {
        self.exigir_trabajo(clave, trabajo)?;
        let grafica = self.grafica_de(clave);
        Ok(self.controlador_de(grafica)?.esperar_trabajo(trabajo)?)
    }

    /// Si terminó, sin esperar.
    pub fn estado_trabajo(&mut self, clave: u64, trabajo: u64) -> Result<bool, Fallo> {
        self.exigir_trabajo(clave, trabajo)?;
        let grafica = self.grafica_de(clave);
        match self.controlador_de(grafica)?.estado_trabajo(trabajo)? {
            EstadoTrabajo::EnCurso => Ok(false),
            EstadoTrabajo::Terminado => Ok(true),
            EstadoTrabajo::Fallido(f) => Err(f.into()),
        }
    }

    pub fn cerrar_dibujo(&mut self, grafica: u32, id: u32) {
        let Ok(c) = self.controlador_de(grafica) else { return };
        if let Err(f) = c.cerrar_cliente(id) {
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
        if cual > parte::DIBUJO {
            s.push_str(&format!("video · parte {} · FALLO: no existe\n", cual));
        }
        let con_grafica = matches!(self.principal, Some(Activo::Modulo { .. }));
        let Some(c) = self.controlador().ok().filter(|_| con_grafica) else {
            linea(&mut s, "video", "disponibilidad", &Err(String::from("la gráfica no está en marcha (ver el informe)")));
            return s;
        };
        for (numero, p) in [
            (parte::ATOM, Parte::Bios),
            (parte::GPU, Parte::Motores),
            (parte::ACELERACION, Parte::Aceleracion),
            (parte::DIBUJO, Parte::Dibujo),
        ] {
            if quiere(numero) {
                lineas(&mut s, &c.probar(p));
            }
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
        if let Ok(c) = self.controlador() {
            lineas(salida, &c.probar(Parte::Pantalla));
        }
        self.tras_probar_pantalla();
    }
}
