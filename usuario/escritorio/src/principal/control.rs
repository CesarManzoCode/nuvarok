//! El control desde fuera (órdenes 40 a 45 del protocolo de ventanas): consultas,
//! acciones, opciones al vuelo y sucesos. Con la pantalla bloqueada no contesta nada.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use dibujo::Rect;
use entorno::codec::{Escritor, Lector};
use entorno::llamar::{Fallo, R};
use entorno::servidor::{Contestacion, Servidor, canal_adjunto};
use entorno::ventanas::orden;
use biblioteca as nv;
use nv::Error;
use nv::canal::{Buzon, ManijaRecibida};
use crate::acomodos::Clase;
use crate::atajos::{Cuando, Selector, accion};
use crate::capas::Nivel;
use crate::control::{DeVentana, Dato, Foto, SUCESOS, diferencias};
use crate::gestor::Ventana;

use super::mando::Suscrito;
use super::{Escritorio, ahora};

/// Lo que va en cada respuesta.
const PARTE: usize = 48 * 1024;
const MAXIMO_SUSCRITOS: usize = 16;
const MAXIMO_AL_VUELO: usize = 256;

const CONSULTAS: &str = "ventanas, ventana [CUAL], espacios, espacio, pantallas, grupos, atajos, capas, animaciones, acomodos, aparatos, puntero, \
    modo, opcion CLAVE, opciones, sucesos y version";

fn malo(texto: String) -> Fallo {
    Fallo::nuevo(Error::ArgumentoInvalido, texto)
}

fn rect(r: Rect) -> Dato {
    Dato::Objeto(alloc::vec![("x", r.x.into()), ("y", r.y.into()), ("ancho", r.ancho.into()), ("alto", r.alto.into())])
}

impl Escritorio {
    pub(super) fn orden_de_control(
        &mut self,
        s: &mut Servidor,
        programa: u32,
        conexion: u64,
        operacion: u32,
        cuerpo: &mut Lector<'_>,
        manijas: Vec<ManijaRecibida>,
    ) -> R<Contestacion> {
        if self.cerrojo.is_some() {
            return Err(Fallo::nuevo(Error::SinDerechos, "la sesión está bloqueada"));
        }
        match operacion {
            orden::IDENTIFICAR => {
                let ventana = cuerpo.u32()?;
                let corto = |t: String| t.chars().take(128).collect::<String>();
                let (de, distribucion) = (corto(cuerpo.texto()?), corto(cuerpo.texto()?));
                self.suya(programa, ventana)?;
                self.gestor.identificar(ventana, &de, &distribucion, ahora());
                self.danos.todo();
            }
            orden::CONSULTAR => {
                let que = cuerpo.texto()?;
                let (json, desde) = (cuerpo.u32()? != 0, cuerpo.u32()? as usize);
                if desde == 0 {
                    let d = self.consulta(que.trim())?;
                    let mut texto = String::new();
                    if json {
                        d.json(&mut texto);
                        texto.push('\n');
                    } else {
                        d.texto(0, &mut texto);
                    }
                    self.mando.respuestas.retain(|r| r.0 != conexion);
                    self.mando.respuestas.push((conexion, texto));
                }
                let i = self.mando.respuestas.iter().position(|r| r.0 == conexion);
                let i = i.ok_or_else(|| Fallo::nuevo(Error::EstadoIncorrecto, "no hay una respuesta a medias"))?;
                let texto = &self.mando.respuestas[i].1;
                let resto = texto.get(desde..).ok_or_else(|| malo(format!("la respuesta no se parte en {}", desde)))?;
                let mut hasta = resto.len().min(PARTE);
                while !resto.is_char_boundary(hasta) {
                    hasta -= 1;
                }
                let mut e = Escritor::default();
                e.u32(texto.len() as u32).texto(&resto[..hasta]);
                if hasta == resto.len() {
                    self.mando.respuestas.remove(i);
                }
                return Ok(e.into());
            }
            orden::ACCION => {
                let a = accion(&cuerpo.texto()?).map_err(malo)?;
                if !self.ejecutar_si(s, a) {
                    return Err(Fallo::nuevo(Error::NoEncontrado, "no había con qué hacerlo"));
                }
            }
            orden::OPCION => {
                let (clave, valor) = (cuerpo.texto()?, cuerpo.texto()?);
                // Con las mismas reglas que lo escrito en los archivos.
                let (clave, valor) = configuracion::esquema::comprobar(&clave, &valor).map_err(malo)?;
                if !configuracion::esquema::es_personal(&clave) {
                    return Err(malo(format!("«{}» es de la máquina: se cambia con `configuracion fijar`", clave)));
                }
                self.mando.al_vuelo.retain(|p| p.0 != clave);
                if self.mando.al_vuelo.len() >= MAXIMO_AL_VUELO {
                    return Err(Fallo::nuevo(Error::Ocupado, "hay demasiadas opciones al vuelo; `recargar` las quita"));
                }
                self.mando.al_vuelo.push((clave, valor));
                self.rehacer(s);
            }
            orden::SUSCRIBIR => {
                let cuales = cuerpo.textos()?;
                if let Some(c) = cuales.iter().find(|c| !SUCESOS.contains(&c.as_str())) {
                    return Err(malo(format!("«{}» no es un suceso; los hay: {}", c, SUCESOS.join(", "))));
                }
                let canal = canal_adjunto(manijas)?;
                if self.mando.suscritos.len() >= MAXIMO_SUSCRITOS {
                    return Err(Fallo::nuevo(Error::Ocupado, "ya hay demasiados oyendo"));
                }
                if self.mando.foto.is_none() {
                    // Desde aquí se compara.
                    self.mando.foto = Some(self.foto_de_control());
                }
                self.mando.suscritos.push(Suscrito { buzon: Buzon::nuevo(canal), cuales });
            }
            orden::PEDIR_ATAJOS => {
                let (ventana, si) = (cuerpo.u32()?, cuerpo.u32()? != 0);
                self.suya(programa, ventana)?;
                self.mando.atajos_pedidos.retain(|v| *v != ventana);
                if si {
                    self.mando.atajos_pedidos.push(ventana);
                }
            }
            otra => return Err(Fallo::nuevo(Error::NoSoportado, format!("el escritorio no tiene la orden {}", otra))),
        }
        Ok(Contestacion::default())
    }

    fn consulta(&self, que: &str) -> R<Dato> {
        let g = &self.gestor;
        let (verbo, resto) = que.split_once(' ').map_or((que, ""), |(a, b)| (a, b.trim()));
        Ok(match verbo {
            "ventanas" => Dato::Lista(g.ventanas().map(|v| self.dato_de_ventana(v)).collect()),
            "ventana" => {
                let cual = Selector::de(if resto.is_empty() { "activa" } else { resto.trim_matches('"') }).map_err(malo)?;
                let v = g.seleccionar(&cual).and_then(|id| g.ventana(id));
                self.dato_de_ventana(v.ok_or_else(|| Fallo::nuevo(Error::NoEncontrado, "ninguna ventana es esa"))?)
            }
            "espacios" => Dato::Lista(self.datos_de_espacios(false)),
            "espacio" => self.datos_de_espacios(true).pop().unwrap_or(Dato::Nada),
            "pantallas" | "monitores" => Dato::Lista(
                (0..g.vistas())
                    .map(|i| {
                        let (espacio, especial) = g.espacios_de(i);
                        let nombre = |n: usize| String::from(g.nombre_de_espacio(n));
                        let reserva = g.reservado(i).map(|n| n.to_string()).join(" ");
                        Dato::Objeto(alloc::vec![
                            ("numero", (i + 1).into()),
                            ("nombre", g.nombre_de_pantalla(i).into()),
                            ("lugar", rect(g.pantalla_de(i))),
                            ("espacio", nombre(espacio).into()),
                            ("especial", especial.map(nombre).into()),
                            ("reservado", reserva.into()),
                            ("activa", (i == g.vista_activa()).into()),
                            ("completa", g.completa_en(i).into()),
                            ("encendida", (!self.pantalla.apagada()).into()),
                        ])
                    })
                    .collect(),
            ),
            "grupos" => Dato::Lista(
                g.grupos()
                    .map(|x| {
                        Dato::Objeto(alloc::vec![
                            ("grupo", x.id.into()),
                            ("ventanas", x.miembros.clone().into()),
                            ("activa", x.actual().into()),
                            ("bloqueado", x.bloqueado.into()),
                        ])
                    })
                    .collect(),
            ),
            "atajos" => Dato::Lista(
                self.atajos
                    .iter()
                    .map(|a| {
                        let teclas = a.teclas.iter().map(|t| t.texto()).collect::<Vec<String>>().join(" ");
                        let cuando = match a.cuando {
                            Cuando::Apretar => "apretar",
                            Cuando::Soltar => "soltar",
                            Cuando::Sostener(_) => "sostener",
                            Cuando::Clic => "clic",
                            Cuando::Arrastre => "arrastre",
                        };
                        Dato::Objeto(alloc::vec![
                            ("teclas", teclas.into()),
                            ("accion", a.texto.as_str().into()),
                            ("nombre", a.nombre.as_str().into()),
                            ("descripcion", a.descripcion.as_str().into()),
                            ("cuando", cuando.into()),
                            ("modo", if a.modo.is_empty() { "normal" } else { a.modo.as_str() }.into()),
                            ("con_bloqueo", a.con_bloqueo.into()),
                        ])
                    })
                    .collect(),
            ),
            "capas" => {
                let mut l = Vec::new();
                for i in 0..g.vistas() {
                    for p in self.capas.de(i, Nivel::Fondo..=Nivel::Bloqueo) {
                        let nivel = match p.capa.nivel {
                            Nivel::Fondo => "fondo",
                            Nivel::Abajo => "abajo",
                            Nivel::Arriba => "arriba",
                            Nivel::Encima => "encima",
                            Nivel::Bloqueo => "bloqueo",
                        };
                        l.push(Dato::Objeto(alloc::vec![
                            ("nombre", p.capa.nombre.as_str().into()),
                            ("pantalla", g.nombre_de_pantalla(i).into()),
                            ("nivel", nivel.into()),
                            ("lugar", rect(p.capa.rect)),
                        ]));
                    }
                }
                Dato::Lista(l)
            }
            "animaciones" => Dato::Lista(
                g.animaciones
                    .todas()
                    .map(|(rama, a)| Dato::Objeto(alloc::vec![("rama", rama.into()), ("ms", ((a.ns / 1_000_000) as i32).into())]))
                    .collect(),
            ),
            "acomodos" => Dato::Lista(Clase::todas().map(Dato::from).collect()),
            "aparatos" => Dato::Lista(
                self.mando
                    .aparatos
                    .iter()
                    .map(|(id, nombre)| Dato::Objeto(alloc::vec![("aparato", (*id).into()), ("nombre", nombre.as_str().into())]))
                    .collect(),
            ),
            "puntero" => Dato::Objeto(alloc::vec![("x", self.puntero.0.into()), ("y", self.puntero.1.into())]),
            "modo" => Dato::from(if self.mando.mano.modo().is_empty() { "normal" } else { self.mando.mano.modo() }),
            "opcion" => {
                let v = self.ajustes.texto(resto).ok_or_else(|| malo(format!("«{}» no es una clave de la configuración", resto)))?;
                v.into()
            }
            "opciones" => {
                let una = |(k, v): &(String, String)| Dato::Objeto(alloc::vec![("clave", k.as_str().into()), ("valor", v.as_str().into())]);
                Dato::Lista(self.mando.al_vuelo.iter().map(una).collect())
            }
            "sucesos" => Dato::Lista(SUCESOS.iter().map(|n| Dato::from(*n)).collect()),
            "version" => Dato::from(env!("CARGO_PKG_VERSION")),
            _ => return Err(malo(format!("no se puede consultar «{}»; se puede: {}", que, CONSULTAS))),
        })
    }

    fn datos_de_espacios(&self, solo_activo: bool) -> Vec<Dato> {
        let g = &self.gestor;
        g.espacios()
            .filter(|e| !solo_activo || e.activo)
            .map(|e| {
                Dato::Objeto(alloc::vec![
                    ("espacio", e.nombre.into()),
                    ("nombre", e.rotulo.into()),
                    ("pantalla", g.nombre_de_pantalla(e.pantalla).into()),
                    ("ventanas", e.ventanas.into()),
                    ("acomodo", e.acomodo.into()),
                    ("visible", e.visible.into()),
                    ("activo", e.activo.into()),
                    ("especial", e.especial.into()),
                    ("urgente", e.urgente.into()),
                ])
            })
            .collect()
    }

    fn dato_de_ventana(&self, v: &Ventana) -> Dato {
        let g = &self.gestor;
        Dato::Objeto(alloc::vec![
            ("ventana", v.id.into()),
            ("titulo", v.titulo.as_str().into()),
            ("titulo_inicial", v.titulo_inicial.as_str().into()),
            ("programa", v.programa.as_str().into()),
            ("distribucion", v.distribucion.as_str().into()),
            ("espacio", g.nombre_de_espacio(v.espacio).into()),
            ("lugar", rect(v.marco)),
            ("activa", (g.foco() == Some(v.id)).into()),
            ("a_la_vista", g.a_la_vista(v.id).into()),
            ("flotante", v.flotante.into()),
            ("completa", v.completa.into()),
            ("maximizada", v.maximizada.into()),
            ("minimizada", v.minimizada.into()),
            ("fijada", v.fijada.into()),
            ("seudo", v.seudo.into()),
            ("dialogo", v.dialogo.into()),
            ("urgente", v.urgente.into()),
            ("grupo", v.grupo.into()),
            ("tragada", v.traga.map(|t| t.0).into()),
            ("contenido", v.contiene.nombre().into()),
            ("etiquetas", v.etiquetas.clone().into()),
        ])
    }

    fn foto_de_control(&self) -> Foto {
        let g = &self.gestor;
        let nombre = |n: usize| String::from(g.nombre_de_espacio(n));
        Foto {
            ventanas: g
                .ventanas()
                .map(|v| DeVentana {
                    id: v.id,
                    programa: v.programa.clone(),
                    titulo: v.titulo.clone(),
                    espacio: nombre(v.espacio),
                    estados: [v.completa, v.maximizada, v.flotante, v.fijada, v.minimizada, v.urgente],
                    grupo: v.grupo,
                })
                .collect(),
            espacios: g.espacios().map(|e| (e.nombre.into(), e.rotulo.into(), g.nombre_de_pantalla(e.pantalla).into())).collect(),
            pantallas: (0..g.vistas())
                .map(|i| {
                    let (espacio, especial) = g.espacios_de(i);
                    (g.nombre_de_pantalla(i).into(), nombre(espacio), especial.map(nombre).unwrap_or_default())
                })
                .collect(),
            activa: g.vista_activa(),
            foco: g.foco(),
            modo: self.mando.mano.modo().into(),
            teclado: self.teclado.activa().into(),
            capas: (0..g.vistas())
                .flat_map(|i| self.capas.de(i, Nivel::Fondo..=Nivel::Bloqueo).map(|p| p.capa.nombre.clone()))
                .collect(),
            grupos_bloqueados: g.grupos_bloqueados,
            grupos_ignorar: g.conducta.grupo_ignorar_bloqueo,
            bloqueada: self.cerrojo.is_some(),
            configuracion: self.mando.configuraciones,
        }
    }

    /// Manda lo que pasó desde la vuelta anterior. Sin nadie que oiga, nada.
    pub(super) fn dar_sucesos(&mut self) {
        if self.mando.suscritos.is_empty() {
            self.mando.foto = None;
            self.mando.sueltos.clear();
            return;
        }
        let ahora_es = self.foto_de_control();
        let mut nuevos = core::mem::take(&mut self.mando.sueltos);
        match &self.mando.foto {
            Some(antes) if *antes == ahora_es => {}
            Some(antes) => nuevos.extend(diferencias(antes, &ahora_es)),
            None => {}
        }
        self.mando.foto = Some(ahora_es);
        for n in nuevos {
            let datos = n.bytes();
            self.mando.suscritos.retain_mut(|x| {
                let quiere = x.cuales.is_empty() || x.cuales.contains(&n.nombre);
                // Al que no lee se le pierden, pero sigue.
                !quiere || x.buzon.enviar(&datos) != Err(Error::ParCerrado)
            });
        }
    }
}
