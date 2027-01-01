//! Las ventanas y sus hijas: crear, presentar, quitar, puntero, capturas y sucesos.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use biblioteca as nv;
use dibujo::Rect;
use entorno::codec::{Escritor, Lector};
use entorno::llamar::{Fallo, R};
use entorno::servidor::{Contestacion, canal_adjunto};
use entorno::ventanas::{Suceso, captura, cursor as puntero_de, estado, opcion};
use nv::canal::ManijaRecibida;
use nv::interfaz::TipoObjeto;
use nv::{Error, Memoria};
use crate::consola::Pide;
use crate::cursor::{self, Forma, LADO};
use crate::gestor::{Contenido, Nueva, Zona};

use super::mando::estreno_de;
use super::{CLAVE_CONSOLA, CLAVE_ESCRIBIR, MAXIMO_VENTANAS, LADO_MAXIMO, PIXELES_MAXIMOS, Enlace, Hija, Puntero, Gesto, Escritorio, ahora};

/// Copia de la memoria del programa lo que cambió; devuelve la zona copiada.
pub(super) fn copiar(memoria: &Memoria, c: &mut Contenido, ancho: i32, alto: i32, toda: bool, cambio: Rect) -> R<Rect> {
    let completa = Rect::nuevo(0, 0, ancho, alto);
    let otra_medida = (c.ancho, c.alto) != (ancho, alto) || c.pixeles.len() != ancho as usize * alto as usize;
    let zona = if otra_medida || toda { completa } else { cambio.cruzar(&completa) };
    if otra_medida {
        let n = ancho as usize * alto as usize;
        let mut pixeles = Vec::new();
        pixeles.try_reserve_exact(n).map_err(|_| Fallo::nuevo(Error::SinMemoria, "no hay memoria para la ventana"))?;
        pixeles.resize(n, 0);
        c.cambiar_por(Contenido { pixeles, ancho, alto, ..Contenido::default() });
    }
    if zona.vacio() {
        return Ok(zona);
    }
    // Las zonas de todo el ancho se leen de una vez.
    let (renglones, largo) = if zona.ancho == ancho { (1, ancho as usize * zona.alto as usize) } else { (zona.alto, zona.ancho as usize) };
    for n in 0..renglones {
        let inicio = (zona.y + n) as usize * ancho as usize + zona.x as usize;
        let destino = &mut c.pixeles[inicio..inicio + largo];
        // SEGURIDAD: son los mismos bytes del tramo de `u32`, que no tiene
        // patrones inválidos y está más alineado de lo que pide `u8`.
        let bytes = unsafe { core::slice::from_raw_parts_mut(destino.as_mut_ptr().cast::<u8>(), largo * 4) };
        memoria
            .leer(inicio as u64 * 4, bytes)
            .map_err(|e| Fallo::nuevo(e, format!("no se pudo leer la memoria de la ventana: {}", e.nombre())))?;
    }
    let mut translucido = false;
    for y in zona.y..zona.abajo() {
        let i = y as usize * ancho as usize + zona.x as usize;
        translucido = translucido || !dibujo::opaco(&c.pixeles[i..i + zona.ancho as usize]);
    }
    c.marca.ensuciar(zona);
    c.translucido = if zona == completa { translucido } else { c.translucido || translucido };
    Ok(zona)
}

impl Escritorio {
    pub(super) fn ensuciar_ventana(&mut self, id: u32) {
        if self.animando {
            return self.danos.todo();
        }
        if self.gestor.a_la_vista(id)
            && let Some(v) = self.gestor.ventana(id)
        {
            self.danos.agregar(v.visto);
        }
    }

    /// Manda un suceso sin esperar; con el canal lleno queda guardado. `false`
    /// si no salió ya (canal lleno o cerrado).
    pub(super) fn enviar(&mut self, ventana: u32, s: Suceso) -> bool {
        if let Some(i) = self.consola_de(ventana) {
            let consola = &mut self.consolas[i].1;
            match s {
                Suceso::Tecla(t) => match consola.tecla(t) {
                    Pide::Nada => {}
                    Pide::Copiar(s) => self.poner_portapapeles(s),
                    Pide::Pegar => consola.pegar(&self.portapapeles),
                },
                Suceso::Rueda { x, y, pasos } => {
                    consola.rueda(x, y, pasos);
                    self.pintar_consola(i);
                }
                Suceso::Raton { x, y, botones, cambiados } => {
                    if consola.raton(x, y, botones, cambiados) {
                        self.pintar_consola(i);
                    }
                }
                Suceso::Foco(tiene) => consola.foco(tiene),
                _ => {}
            }
            return true;
        }
        let Some(e) = self.enlaces.iter_mut().find(|e| e.ventana == ventana) else { return false };
        e.sucesos.enviar(&s.bytes()).is_ok() && !e.sucesos.pendiente()
    }

    /// Cuenta a cada ventana su tamaño y el foco cuando cambian.
    pub(super) fn contar_cambios(&mut self) {
        for i in 0..self.enlaces.len() {
            let ventana = self.enlaces[i].ventana;
            let Some(medida) = self.gestor.tamano_cliente(ventana) else { continue };
            if medida != self.enlaces[i].avisado {
                let suceso = Suceso::Tamano { ancho: medida.0 as u32, alto: medida.1 as u32 };
                // Con algo pendiente se cuenta después, ya con la medida de entonces.
                if !self.enlaces[i].sucesos.pendiente() && self.enlaces[i].sucesos.enviar(&suceso.bytes()) != Err(Error::DebeEsperar) {
                    self.enlaces[i].avisado = medida;
                }
            }
        }
        for i in 0..self.consolas.len() {
            let consola = &self.consolas[i].1;
            let Some(medida) = consola.ventana.and_then(|v| self.gestor.tamano_cliente(v)) else { continue };
            let e = self.estilo.escala;
            let rejilla = ((medida.0 / (8 * e)).max(1) as u32, (medida.1 / (16 * e)).max(1) as u32);
            if rejilla != consola.rejilla.tamano() {
                self.pintar_consola(i);
            }
        }
        for i in 0..self.enlaces.len() {
            let Some(v) = self.gestor.ventana(self.enlaces[i].ventana) else { continue };
            // A veces se le dice otra cosa que lo que se ve.
            let completa = if v.aspecto.completa_como_pida == Some(true) {
                self.mando.completas_pedidas.contains(&v.id)
            } else {
                v.dicha.map_or(v.completa, |d| d.0)
            };
            let bits = u32::from(completa) * estado::COMPLETA
                | u32::from(v.minimizada) * estado::MINIMIZADA
                | u32::from(!v.flotante && !completa) * estado::TESELADA;
            if bits != self.enlaces[i].estado
                && !self.enlaces[i].sucesos.pendiente()
                && self.enlaces[i].sucesos.enviar(&Suceso::Estado(bits).bytes()) != Err(Error::DebeEsperar)
            {
                self.enlaces[i].estado = bits;
            }
        }
        self.contar_captura();
        let foco = self.gestor.foco();
        if foco != self.foco_avisado {
            if let Some(v) = self.foco_avisado {
                self.enviar(v, Suceso::Foco(false));
            }
            if let Some(v) = foco {
                self.enviar(v, Suceso::Foco(true));
            }
            self.foco_avisado = foco;
            self.danos.todo();
        }
    }

    /// Quita una ventana y sus hijas; con `terminar`, su programa si no le
    /// queda otra.
    pub(super) fn quitar_ventana(&mut self, id: u32, terminar: bool) {
        // Las hijas se crean después que su madre: no hay ciclos.
        while let Some(h) = self.hijas.iter().find(|h| h.madre == id).map(|h| h.id) {
            self.quitar_ventana(h, false);
        }
        self.punteros.retain(|p| p.ventana != id);
        self.capturas.retain(|c| c.0 != id);
        self.mando.atajos_pedidos.retain(|v| *v != id);
        self.mando.completas_pedidas.retain(|v| *v != id);
        if self.captada == Some(id) {
            self.captada = None;
        }
        let es_hija = self.hijas.iter().any(|h| h.id == id);
        nv::medir::anotar(nv::medir::nota::VENTANA_FIN, u64::from(id), &[]);
        self.hijas.retain(|h| h.id != id);
        if !es_hija {
            self.gestor.quitar(id, ahora());
        }
        let programa = if let Some(i) = self.consola_de(id) {
            // Al soltar el canal el programa ve su terminal cerrada.
            let programa = self.consolas.remove(i).0;
            self.por_cancelar.push(CLAVE_CONSOLA + u64::from(programa));
            self.por_cancelar.push(CLAVE_ESCRIBIR + u64::from(programa));
            Some(programa)
        } else {
            let i = self.enlaces.iter().position(|e| e.ventana == id);
            let e = i.map(|i| self.enlaces.remove(i));
            e.filter(|e| e.opciones & opcion::SIN_TERMINAR == 0 && !es_hija).map(|e| e.programa)
        };
        if let Some(programa) = programa
            && terminar
            && !self.enlaces.iter().any(|e| e.programa == programa)
            && let Some(i) = self.programas.iter().position(|p| p.id == programa)
        {
            // Lo cierra la persona: no se avisa del código con que termine.
            let p = self.programas.remove(i);
            match p.proceso.terminar(-1) {
                Ok(()) | Err(Error::EstadoIncorrecto) => {}
                Err(e) => self.aviso(&p.nombre, &format!("no se pudo terminar: {}", e.nombre())),
            }
        }
        if self.sobre == Some(id) {
            self.sobre = None;
        }
        // Cerrar un menú no suelta lo que se estaba haciendo en otra ventana.
        if matches!(self.gesto, Gesto::Dentro(v) | Gesto::Mover { id: v, .. } | Gesto::Estirar { id: v, .. } if v == id) {
            self.gesto = Gesto::Nada;
        }
        self.danos.todo();
    }

    /// Dónde se ve una hija; `None` si su madre no está a la vista.
    pub(super) fn rect_hija(&self, id: u32) -> Option<Rect> {
        let h = self.hijas.iter().find(|h| h.id == id)?;
        let base = if self.hijas.iter().any(|m| m.id == h.madre) {
            self.rect_hija(h.madre)?
        } else {
            let v = self.gestor.ventana(h.madre).filter(|_| self.gestor.a_la_vista(h.madre))?;
            self.gestor.cliente(v, v.visto)
        };
        Some(Rect::nuevo(base.x.saturating_add(h.x), base.y.saturating_add(h.y), h.contenido.ancho, h.contenido.alto))
    }

    /// La ventana del mosaico de la que cuelga una hija.
    pub(super) fn raiz_de(&self, mut id: u32) -> u32 {
        while let Some(h) = self.hijas.iter().find(|h| h.id == id) {
            id = h.madre;
        }
        id
    }

    pub(super) fn golpe_hija(&self, x: i32, y: i32) -> Option<u32> {
        self.hijas.iter().rev().map(|h| h.id).find(|id| self.rect_hija(*id).is_some_and(|r| r.contiene(x, y)))
    }

    pub(super) fn ensuciar_hija(&mut self, id: u32) {
        if let Some(r) = self.rect_hija(id) {
            self.danos.agregar(r);
        }
    }

    /// El puntero que toca sobre el contenido de `id`.
    pub(super) fn puntero_sobre(&mut self, id: u32) {
        match self.punteros.iter().find(|p| p.ventana == id) {
            Some(p) if p.forma == Forma::Propia => {
                if self.forma != Forma::Propia || self.cursor.0 != p.imagen || self.cursor.1 != p.punta {
                    self.cursor = (p.imagen.clone(), p.punta);
                    self.forma = Forma::Propia;
                    self.pantalla.forma(&self.cursor.0, self.cursor.1);
                    self.danos.agregar(self.puntero_dibujado);
                }
            }
            Some(p) => {
                let forma = p.forma;
                self.poner_forma(forma, false);
            }
            None => self.poner_forma(Forma::Flecha, false),
        }
    }

    /// Activa o suelta la captura según quién tiene el foco.
    pub(super) fn contar_captura(&mut self) {
        let debe = self
            .gestor
            .foco()
            .filter(|f| self.menu.is_none() && self.capturas.iter().any(|c| c.0 == *f && c.1 != captura::NINGUNA));
        if debe == self.captada {
            return;
        }
        if let Some(v) = self.captada {
            self.enviar(v, Suceso::Captura(false));
            self.poner_forma(Forma::Flecha, false);
        }
        self.captada = debe;
        if let Some(v) = debe {
            self.enviar(v, Suceso::Captura(true));
            if self.modo_de_captura(v) & 3 == captura::FIJAR {
                self.poner_forma(Forma::Oculto, false);
            }
        }
    }

    pub(super) fn modo_de_captura(&self, ventana: u32) -> u32 {
        self.capturas.iter().find(|c| c.0 == ventana).map_or(captura::NINGUNA, |c| c.1)
    }

    pub(super) fn pedir_cerrar(&mut self, id: u32) {
        // Una regla puede protegerla un rato al abrirse.
        if self.gestor.ventana(id).is_some_and(|v| ahora() < v.no_cerrar_hasta) {
            return;
        }
        if self.consola_de(id).is_some() {
            return self.quitar_ventana(id, true);
        }
        let momento = ahora();
        let Some(e) = self.enlaces.iter_mut().find(|e| e.ventana == id) else { return };
        // Pedido otra vez sin que haya dicho nada en dos segundos: no responde.
        let sordo = e.cierre.is_some_and(|c| momento.saturating_sub(c) > 2_000_000_000);
        e.cierre = e.cierre.or(Some(momento));
        if sordo || !self.enviar(id, Suceso::Cerrar) {
            self.quitar_ventana(id, true);
        }
    }

    /// El enlace de una ventana de ese programa.
    pub(super) fn suya(&self, programa: u32, ventana: u32) -> R<usize> {
        self.enlaces
            .iter()
            .position(|e| e.ventana == ventana && e.programa == programa)
            .ok_or_else(|| Fallo::nuevo(Error::NoEncontrado, format!("no hay una ventana {} de este programa", ventana)))
    }

    pub(super) fn crear_ventana(&mut self, programa: u32, conexion: u64, cuerpo: &mut Lector<'_>, manijas: Vec<ManijaRecibida>) -> R<Contestacion> {
        let titulo: String = cuerpo.texto()?.chars().take(200).collect();
        let (ancho, alto, opciones) = (cuerpo.u32()?, cuerpo.u32()?, cuerpo.u32()?);
        let sucesos = canal_adjunto(manijas)?;
        if self.gestor.cuantas() >= MAXIMO_VENTANAS {
            return Err(Fallo::nuevo(Error::Ocupado, format!("ya hay {} ventanas", MAXIMO_VENTANAS)));
        }
        let pedido = (ancho.clamp(1, LADO_MAXIMO) as i32, alto.clamp(1, LADO_MAXIMO) as i32);
        self.cerrar_menu();
        let nombre = self.programas.iter().find(|p| p.id == programa).map_or("", |p| p.nombre.as_str());
        let dialogo = opciones & opcion::DIALOGO != 0;
        // La abrió otra de la misma sesión: si es una terminal, puede quedar tragada.
        let tragada = self
            .enlaces
            .iter()
            .filter(|e| !dialogo && e.programa == programa && e.conexion != conexion)
            .filter_map(|e| self.gestor.ventana(e.ventana))
            .filter(|v| self.gestor.conducta.traga(&v.programa, &v.titulo))
            .map(|v| v.id)
            .next_back();
        let (estreno, propias) = estreno_de(&mut self.mando.por_estrenar, programa);
        let nueva = Nueva {
            titulo: &titulo,
            programa: nombre,
            pedido,
            dialogo,
            sin_marco: opciones & opcion::SIN_MARCO != 0,
            tragada,
            estreno,
            propias,
            ..Nueva::default()
        };
        let id = self.gestor.crear_con(nueva, ahora());
        nv::medir::anotar(nv::medir::nota::VENTANA, u64::from(id), titulo.as_bytes());
        self.ultima_ventana = ahora();
        let (w, h) = self.gestor.tamano_cliente(id).unwrap_or(pedido);
        self.enlaces.push(Enlace {
            ventana: id,
            programa,
            conexion,
            sucesos: nv::canal::Buzon::nuevo(sucesos),
            memoria: None,
            avisado: (w, h),
            cierre: None,
            opciones,
            estado: 0,
        });
        self.danos.todo();
        let mut r = Escritor::default();
        r.u32(id).u32(w as u32).u32(h as u32);
        Ok(r.into())
    }

    pub(super) fn crear_hija(&mut self, programa: u32, conexion: u64, cuerpo: &mut Lector<'_>, manijas: Vec<ManijaRecibida>) -> R<Contestacion> {
        let madre = cuerpo.u32()?;
        let (x, y) = (cuerpo.i32()?.clamp(-16384, 16384), cuerpo.i32()?.clamp(-16384, 16384));
        let (_, _, opciones) = (cuerpo.u32()?, cuerpo.u32()?, cuerpo.u32()?);
        let sucesos = canal_adjunto(manijas)?;
        self.suya(programa, madre)?;
        if self.gestor.cuantas() + self.hijas.len() >= MAXIMO_VENTANAS {
            return Err(Fallo::nuevo(Error::Ocupado, format!("ya hay {} ventanas", MAXIMO_VENTANAS)));
        }
        let id = self.gestor.numero_nuevo();
        self.hijas.push(Hija { id, madre, x, y, agarre: opciones & opcion::AGARRE != 0, contenido: Contenido::default() });
        self.enlaces.push(Enlace {
            ventana: id,
            programa,
            conexion,
            sucesos: nv::canal::Buzon::nuevo(sucesos),
            memoria: None,
            avisado: (0, 0),
            cierre: None,
            opciones,
            estado: 0,
        });
        let mut r = Escritor::default();
        r.u32(id);
        Ok(r.into())
    }

    pub(super) fn fijar_puntero(&mut self, programa: u32, cuerpo: &mut Lector<'_>, manijas: Vec<ManijaRecibida>) -> R<Contestacion> {
        let ventana = cuerpo.u32()?;
        let que = cuerpo.u32()?;
        self.suya(programa, ventana)?;
        let (mut imagen, mut punta) = (Vec::new(), (0, 0));
        let forma = match que {
            puntero_de::OCULTO => Forma::Oculto,
            puntero_de::TEXTO => Forma::Texto,
            puntero_de::MANO => Forma::Mano,
            puntero_de::ESPERA => Forma::Espera,
            puntero_de::PROHIBIDO => Forma::Prohibido,
            puntero_de::CRUZ => Forma::Cruz,
            puntero_de::MOVER => Forma::Mover,
            puntero_de::HORIZONTAL => Forma::Horizontal,
            puntero_de::VERTICAL => Forma::Vertical,
            puntero_de::DIAGONAL_PRINCIPAL => Forma::DiagonalPrincipal,
            puntero_de::DIAGONAL_CONTRARIA => Forma::DiagonalContraria,
            puntero_de::IMAGEN => {
                let (x, y) = (cuerpo.i32()?, cuerpo.i32()?);
                let (ancho, alto) = (cuerpo.u32()? as usize, cuerpo.u32()? as usize);
                if ancho == 0 || alto == 0 || ancho > LADO || alto > LADO {
                    return Err(Fallo::nuevo(Error::ArgumentoInvalido, "el puntero mide de 1 a 64 puntos de lado"));
                }
                let Some(m) = manijas.into_iter().next().filter(|m| m.tipo == Some(TipoObjeto::Memoria)) else {
                    return Err(Fallo::nuevo(Error::TipoIncorrecto, "falta la memoria del puntero"));
                };
                let mut crudo = alloc::vec![0u8; ancho * alto * 4];
                Memoria::desde_manija(m.manija)
                    .leer(0, &mut crudo)
                    .map_err(|e| Fallo::nuevo(e, "no se pudo leer la memoria del puntero"))?;
                let pixeles: Vec<u32> = crudo.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
                imagen = cursor::propia(&pixeles, ancho);
                punta = (x.clamp(0, LADO as i32 - 1) as u32, y.clamp(0, LADO as i32 - 1) as u32);
                Forma::Propia
            }
            _ => Forma::Flecha,
        };
        self.punteros.retain(|p| p.ventana != ventana);
        self.punteros.push(Puntero { ventana, forma, imagen, punta });
        let (x, y) = self.puntero;
        let debajo = self.golpe_hija(x, y).or_else(|| match self.gestor.golpe(x, y) {
            Some((id, Zona::Contenido(..))) => Some(id),
            _ => None,
        });
        if debajo == Some(ventana) && self.menu.is_none() && self.captada != Some(ventana) {
            self.puntero_sobre(ventana);
        }
        Ok(Contestacion::default())
    }

    pub(super) fn presentar_ventana(&mut self, programa: u32, cuerpo: &mut Lector<'_>, manijas: Vec<ManijaRecibida>) -> R<Contestacion> {
        let ventana = cuerpo.u32()?;
        let (ancho, alto) = (cuerpo.u32()?, cuerpo.u32()?);
        let mut cambio = [0i32; 4];
        for c in &mut cambio {
            *c = cuerpo.u32()?.min(LADO_MAXIMO) as i32;
        }
        let i = self.suya(programa, ventana)?;
        let nueva = match manijas.into_iter().next() {
            Some(m) if m.tipo == Some(TipoObjeto::Memoria) => {
                self.enlaces[i].memoria = Some(Memoria::desde_manija(m.manija));
                true
            }
            Some(_) => return Err(Fallo::nuevo(Error::TipoIncorrecto, "lo adjunto no es memoria")),
            None => false,
        };
        if ancho == 0 || alto == 0 || ancho > LADO_MAXIMO || alto > LADO_MAXIMO || u64::from(ancho) * u64::from(alto) > PIXELES_MAXIMOS {
            return Err(Fallo::nuevo(Error::ArgumentoInvalido, format!("contenido de {}×{}: demasiado grande o vacío", ancho, alto)));
        }
        let Some(memoria) = &self.enlaces[i].memoria else {
            return Err(Fallo::nuevo(Error::EstadoIncorrecto, "todavía no se adjuntó la memoria de esta ventana"));
        };
        let cambiado = Rect::nuevo(cambio[0], cambio[1], cambio[2], cambio[3]);
        if let Some(h) = self.hijas.iter().position(|h| h.id == ventana) {
            self.ensuciar_hija(ventana);
            let Some(memoria) = &self.enlaces[i].memoria else { return Ok(Contestacion::default()) };
            copiar(memoria, &mut self.hijas[h].contenido, ancho as i32, alto as i32, nueva, cambiado)?;
            self.ensuciar_hija(ventana);
            return Ok(Contestacion::default());
        }
        let Some(v) = self.gestor.ventana_mut(ventana) else {
            return Err(Fallo::nuevo(Error::NoEncontrado, "la ventana ya no existe"));
        };
        let antes = v.contenido.translucido;
        if v.contenido.pixeles.is_empty() {
            nv::medir::anotar(nv::medir::nota::PRIMER_CUADRO, u64::from(ventana), &[]);
        }
        let zona = copiar(memoria, &mut v.contenido, ancho as i32, alto as i32, nueva, cambiado)?;
        let entera = antes != v.contenido.translucido;
        if self.animando {
            self.danos.todo();
        } else if self.gestor.a_la_vista(ventana)
            && let Some(v) = self.gestor.ventana(ventana)
        {
            let c = self.gestor.cliente(v, v.visto);
            if entera {
                self.danos.agregar(v.visto);
            } else {
                self.danos.agregar_de(u64::from(ventana), Rect::nuevo(c.x + zona.x, c.y + zona.y, zona.ancho, zona.alto).cruzar(&c));
            }
        }
        Ok(Contestacion::default())
    }
}
