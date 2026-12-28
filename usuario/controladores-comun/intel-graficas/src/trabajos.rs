//! Las operaciones 2D sobre búferes, lo que se trae de otra gráfica y las
//! comprobaciones de los motores.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::fallo::{Causa, Fallo};
use controlador::familias::video::*;

use crate::controlador_video::{Intel, LADO_MAXIMO};
use crate::memoria::PAGINA;
use crate::mmio::Mmio;
use crate::motor::{Componer, Composicion, Copias, Superficie};
use crate::sombreadores;

/// Las superficies de las comprobaciones.
const TODA: Zona2d = Zona2d { x: 0, y: 0, ancho: 64, alto: 64 };

pub(crate) fn sin_copias() -> Fallo {
    Fallo::no_soportado("las copias y las órdenes en esta gráfica")
}

fn argumento(texto: String) -> Fallo {
    Fallo::nuevo(Causa::Argumento, texto)
}

pub(crate) fn dentro(z: &Zona2d, forma: &Forma) -> Result<(u32, u32, u32, u32), Fallo> {
    let cabe = z.ancho > 0
        && z.alto > 0
        && z.x.checked_add(z.ancho).is_some_and(|f| f <= forma.ancho)
        && z.y.checked_add(z.alto).is_some_and(|f| f <= forma.alto);
    if !cabe {
        return Err(argumento(format!("la zona {}×{} en ({}, {}) no está dentro de {}×{}", z.ancho, z.alto, z.x, z.y, forma.ancho, forma.alto)));
    }
    Ok((z.x, z.y, z.ancho, z.alto))
}

impl Intel {
    pub(crate) fn motor(&mut self) -> Result<(&mut Copias, &Mmio), Fallo> {
        let mmio = &self.hw.mmio;
        Ok((self.copias.as_mut().ok_or_else(sin_copias)?, mmio))
    }

    /// Pasa al diario lo que los motores fueron dejando dicho.
    pub(crate) fn anotar_pegas(&mut self) {
        for p in self.copias.as_mut().map(Copias::pegas).unwrap_or_default() {
            self.diario.avisar(p);
        }
    }

    /// Las operaciones 2D que sabe hacer.
    pub(crate) fn operaciones(&self) -> u32 {
        match &self.copias {
            None => 0,
            Some(c) if c.calcula() => {
                operaciones::LLENAR | operaciones::COPIAR | operaciones::MEZCLAR | operaciones::ESCALAR | operaciones::CONVERTIR
            }
            Some(_) => operaciones::LLENAR | operaciones::COPIAR,
        }
    }

    /// Un búfer sobre memoria de otra gráfica.
    pub(crate) fn traer(&mut self, pedido: &PedidoImportar<'_>) -> Result<BuferCreado, Fallo> {
        let f = &pedido.forma;
        let linea = u64::from(f.ancho) * u64::from(f.formato.bytes());
        let lineas = u64::from(f.alto) + if f.formato.con_croma() { u64::from(f.alto.div_ceil(2)) } else { 0 };
        let pide = u64::from(pedido.paso).saturating_mul(lineas.saturating_sub(1)).saturating_add(linea);
        if f.ancho == 0 || f.alto == 0 || f.ancho > LADO_MAXIMO || f.alto > LADO_MAXIMO || pedido.desde % PAGINA != 0 {
            return Err(argumento(format!("importar {}×{} desde el byte {:#x}", f.ancho, f.alto, pedido.desde)));
        }
        // La pantalla cuenta las líneas de 64 en 64 bytes.
        if u64::from(pedido.paso) < linea || pedido.paso % 64 != 0 || pide > pedido.bytes {
            return Err(argumento(format!("importar {}×{} con {} bytes por línea en {} bytes", f.ancho, f.alto, pedido.paso, pedido.bytes)));
        }
        let b = self.gestor.importar(&self.hw.mmio, pedido.memoria, pedido.desde, pedido.bytes)?;
        self.registrar(b, Some(*f), pedido.paso)
    }

    /// Un búfer como lo entienden los motores.
    fn superficie(&self, id: u32) -> Result<(Superficie, Forma), Fallo> {
        let g = self.bufers.get(&id).ok_or_else(|| argumento(format!("no hay un búfer {id}")))?;
        let forma = g.forma.ok_or_else(|| argumento(format!("el búfer {id} no es una superficie")))?;
        let bytes = forma.formato.bytes();
        if forma.formato.con_croma() || !matches!(bytes, 2 | 4 | 8) {
            return Err(Fallo::no_soportado("operaciones 2D en ese formato"));
        }
        let formato = sombreadores::formato(forma.formato);
        Ok((Superficie { va: g.b.ggtt, paso: g.paso, bytes, formato, propia: g.b.en_lmem }, forma))
    }

    pub(crate) fn operacion(&mut self, op: &Operacion2d) -> Result<u64, Fallo> {
        // Un cuadro de video a RGB no lo hacen estos motores sino los de video.
        if matches!(op.que, Que2d::Convertir | Que2d::Escalar { .. })
            && self.bufers.get(&op.origen).and_then(|g| g.forma).is_some_and(|f| f.formato.con_croma())
        {
            let (video, motores) = self.video.as_mut().zip(self.copias.as_mut()).ok_or_else(|| Fallo::no_soportado("convertir video en esta gráfica"))?;
            return video.presentar(&self.hw.mmio, &mut self.gestor, motores, op, &self.bufers);
        }
        let (destino, forma_destino) = self.superficie(op.destino)?;
        // El motor de copias cuenta la separación entre líneas en 15 bits y
        // píxeles de hasta 4 bytes; lo demás va por las unidades de cálculo.
        let sencilla = |s: &Superficie| s.bytes != 8 && s.paso <= 0x7fff;
        if let Que2d::Llenar { color } = op.que {
            let zona = dentro(&op.hasta, &forma_destino)?;
            if destino.bytes == 8 {
                return Err(Fallo::no_soportado("llenar un formato de 64 bits con un color de 32"));
            }
            let (copias, mmio) = self.motor()?;
            if sencilla(&destino) {
                return copias.llenar(mmio, destino, zona, color);
            }
            let c = Componer { que: Composicion::Llenar([color, 0]), destino, hasta: zona, origen: None, desde: zona, bilineal: false };
            return copias.componer(mmio, &c);
        }
        let (origen, forma_origen) = self.superficie(op.origen)?;
        let desde = dentro(&op.desde, &forma_origen)?;
        let escala = matches!(op.que, Que2d::Escalar { .. });
        // Solo escalar usa el tamaño del destino.
        let hasta = if escala { op.hasta } else { Zona2d { ancho: desde.2, alto: desde.3, ..op.hasta } };
        let hasta = dentro(&hasta, &forma_destino)?;
        let cruzan = |a: u32, la: u32, b: u32, lb: u32| a < b + lb && b < a + la;
        if op.origen == op.destino && cruzan(desde.0, desde.2, hasta.0, hasta.2) && cruzan(desde.1, desde.3, hasta.1, hasta.3) {
            return Err(Fallo::no_soportado("operar una zona sobre sí misma"));
        }
        let (copias, mmio) = self.motor()?;
        let (que, bilineal) = match op.que {
            Que2d::Copiar => {
                if origen.bytes != destino.bytes {
                    return Err(Fallo::no_soportado("copiar entre formatos de distinto tamaño"));
                }
                if sencilla(&origen) && sencilla(&destino) {
                    return copias.copiar(mmio, destino, hasta, origen, (desde.0, desde.1));
                }
                (Composicion::Copiar, false)
            }
            Que2d::Mezclar { alfa } => (Composicion::Mezclar(f32::from(alfa) / 255.0), false),
            Que2d::Escalar { bilineal } => (Composicion::Copiar, bilineal),
            _ => (Composicion::Copiar, false),
        };
        // Copiar no convierte: los bits pasan tal cual, así que el formato del
        // origen se lee como el del destino.
        let origen = if matches!(op.que, Que2d::Copiar) { Superficie { formato: destino.formato, ..origen } } else { origen };
        copias.componer(mmio, &Componer { que, destino, hasta, origen: Some(origen), desde, bilineal })
    }

    /// Llena una superficie, la copia a otra y mira lo que quedó.
    pub(crate) fn probar_copias(&mut self) -> Vec<Comprobacion> {
        let copia = self.con_dos(Intel::copiar_y_mirar);
        let una = |nombre: &str, resultado| Comprobacion { parte: String::from("copias"), nombre: String::from(nombre), resultado };
        let mut v = vec![una("llenar y copiar", copia)];
        if self.copias.as_ref().is_some_and(Copias::calcula) {
            let mezcla = self.con_dos(Intel::mezclar_y_mirar);
            v.push(una("mezclar con las unidades de cálculo", mezcla));
        }
        v
    }

    /// Prueba algo con dos superficies de 64×64 que luego suelta.
    fn con_dos(&mut self, prueba: fn(&mut Intel, u32, u32) -> Result<String, Fallo>) -> Result<String, Fallo> {
        if self.copias.is_none() {
            return Err(sin_copias());
        }
        let pedido = PedidoBufer { donde: Donde::Video, forma: Some(Forma { ancho: 64, alto: 64, formato: Formato::Xrgb8888 }), bytes: 0 };
        let a = self.crear_bufer(&pedido)?.id;
        let b = match self.crear_bufer(&pedido) {
            Ok(b) => b.id,
            Err(f) => {
                self.destruir_bufer(a)?;
                return Err(f);
            }
        };
        let r = prueba(self, a, b);
        self.destruir_bufer(a)?;
        self.destruir_bufer(b)?;
        r
    }

    /// Un píxel de una superficie de 32 bits, como quedó en la memoria.
    fn pixel(&self, id: u32, x: u32, y: u32) -> Result<u32, Fallo> {
        let g = self.bufers.get(&id).ok_or_else(|| argumento(format!("no hay un búfer {id}")))?;
        let mut leido = [0u8; 4];
        let d = u64::from(g.paso) * u64::from(y) + u64::from(x) * 4;
        g.b.memoria.leer(d, &mut leido).map_err(|e: nv::Error| Fallo::sistema("MemoriaLeer", e))?;
        Ok(u32::from_le_bytes(leido))
    }

    fn llenar_toda(&mut self, id: u32, color: u32) -> Result<u64, Fallo> {
        self.operar(&Operacion2d { que: Que2d::Llenar { color }, origen: 0, destino: id, desde: TODA, hasta: TODA })
    }

    fn copiar_y_mirar(&mut self, a: u32, b: u32) -> Result<String, Fallo> {
        const COLOR: u32 = 0x00a5_5a3c;
        self.llenar_toda(a, COLOR)?;
        let valla = self.operar(&Operacion2d { que: Que2d::Copiar, origen: a, destino: b, desde: TODA, hasta: TODA })?;
        self.esperar_valla(None, valla, 1_000_000)?;
        for (x, y) in [(0, 0), (63, 63)] {
            let v = self.pixel(b, x, y)?;
            if v != COLOR {
                return Err(Fallo::protocolo(format!("en ({x}, {y}) quedó {v:#010x} y se puso {COLOR:#010x}")));
            }
        }
        Ok(format!("64×64 llenados y copiados (trabajo {valla})"))
    }

    fn mezclar_y_mirar(&mut self, a: u32, b: u32) -> Result<String, Fallo> {
        self.llenar_toda(a, 0x00ff_0000)?;
        self.llenar_toda(b, 0x0000_00ff)?;
        let que = Que2d::Mezclar { alfa: 51 };
        let valla = self.operar(&Operacion2d { que, origen: a, destino: b, desde: TODA, hasta: TODA })?;
        self.esperar_valla(None, valla, 1_000_000)?;
        // Una quinta parte de rojo sobre azul: 51 y 204.
        for (x, y) in [(0, 0), (31, 40), (63, 63)] {
            let v = self.pixel(b, x, y)?;
            let (rojo, azul) = (v >> 16 & 0xff, v & 0xff);
            if rojo.abs_diff(51) > 1 || azul.abs_diff(204) > 1 || v >> 8 & 0xff != 0 {
                return Err(Fallo::protocolo(format!("en ({x}, {y}) quedó {v:#010x} y debía ser 0xff3300cc")));
            }
        }
        Ok(format!("64×64 mezclados (trabajo {valla})"))
    }

    /// Dibuja un triángulo en un espacio de cliente y mira dentro y fuera.
    pub(crate) fn probar_dibujo(&mut self) -> Vec<Comprobacion> {
        let resultado = self.con_dos(|intel, a, b| {
            let cliente = intel.abrir_cliente()?;
            let r = intel.dibujar_y_mirar(cliente, a, b);
            intel.cerrar_cliente(cliente)?;
            r
        });
        vec![Comprobacion { parte: String::from("dibujo"), nombre: String::from("un triángulo"), resultado }]
    }

    fn dibujar_y_mirar(&mut self, cliente: u32, destino: u32, datos: u32) -> Result<String, Fallo> {
        const EN_DESTINO: u64 = INICIO_CLIENTE;
        const EN_DATOS: u64 = INICIO_CLIENTE + (1 << 20);
        const EN_INDICES: u64 = 1024;
        // La mitad de abajo a la izquierda, en verde.
        let punto = |x: f32, y: f32| cuadro::Vertice { posicion: [x, y, 0.5, 1.0], color: [0.0, 1.0, 0.0, 1.0], textura: [0.0; 2] };
        let vertices = [punto(-1.0, -1.0), punto(1.0, 1.0), punto(-1.0, 1.0)];
        let g = self.bufers.get(&datos).ok_or_else(|| argumento(format!("no hay un búfer {datos}")))?;
        let octetos: Vec<u8> = vertices.iter().flat_map(|v| v.palabras()).flat_map(u32::to_le_bytes).collect();
        let indices: Vec<u8> = [0u16, 1, 2].into_iter().flat_map(u16::to_le_bytes).collect();
        for (d, b) in [(0, &octetos), (EN_INDICES, &indices)] {
            g.b.memoria.escribir(d, b).map_err(|e: nv::Error| Fallo::sistema("MemoriaEscribir", e))?;
        }
        let paso = self.bufers.get(&destino).map_or(0, |g| g.paso);
        self.mapear(cliente, destino, EN_DESTINO, true, false)?;
        self.mapear(cliente, datos, EN_DATOS, false, false)?;
        let superficie =
            controlador::familias::video::Superficie { direccion: EN_DESTINO, ancho: 64, alto: 64, paso, formato: FormatoPixel::Xrgb8888 };
        let llamada = cuadro::Llamada::nueva(
            cuadro::Zona::nueva(EN_DATOS, octetos.len() as u64),
            cuadro::Zona::nueva(EN_DATOS + EN_INDICES, indices.len() as u64),
            cuadro::AnchoIndice::Bits16,
            3,
            cuadro::Sombreado::Color,
        );
        let c = Cuadro { destino: superficie, profundidad: None, limpiar: Some([1.0, 0.0, 0.0, 1.0]), limpiar_z: None, dibujos: vec![llamada] };
        let trabajo = self.dibujar(cliente, &c)?;
        self.esperar_trabajo(trabajo)?;
        for (x, y, esperado) in [(5, 50, 0xff00), (0, 63, 0xff00), (50, 5, 0xff_0000), (63, 0, 0xff_0000)] {
            let v = self.pixel(destino, x, y)?;
            if v & 0xff_ffff != esperado {
                return Err(Fallo::protocolo(format!("en ({x}, {y}) quedó {v:#010x} y debía ser {esperado:#08x}")));
            }
        }
        Ok(format!("un triángulo de 64×64 (trabajo {trabajo})"))
    }
}
