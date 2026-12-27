//! De un descriptor de informes a aparatos de entrada, y de cada informe a sus
//! sucesos.
//!
//! Cada colección de aplicación que se entiende es un aparato; las que son parte
//! de lo mismo se juntan (las teclas de multimedia con su teclado, el ratón de
//! respaldo de un panel con su panel). Lo demás (colecciones del fabricante) se
//! deja.

use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::tiempo::{Duracion, Instante};
use controlador::familias::entrada::{
    Capacidades, Conexion, Contacto, InfoAparato, InfoEje, Lapiz, PASOS_RUEDA, Salida, Suceso, Superficie, boton, clase, eje,
};

use crate::descriptor::{APLICACION, Campo, Descriptor, TipoInforme};
use crate::informe;
use crate::rarezas::Validez;
use crate::usos::{self, dig, escritorio, pag, simulacion};

/// Sin noticias de unos contactos que estaban puestos, se dan por levantados: un
/// panel que toca manda informes sin parar, y hay alguno que no avisa al soltar.
const SOLTAR_CONTACTOS: Duracion = Duracion::desde_ms(200);

/// Cuántos contactos se siguen como mucho.
const MAX_CONTACTOS: usize = 32;
/// Teclas y botones apretados a la vez en un informe.
const MAX_PULSADAS: usize = 128;

/// Quién es el aparato, para sus `InfoAparato`.
#[derive(Clone, Debug, Default)]
pub struct Datos {
    pub nombre: String,
    pub fabricante: u16,
    pub producto: u16,
    pub version: u16,
    pub conexion: Conexion,
    pub ruta: String,
    /// Qué bit marca un contacto, en los que no hacen caso a la especificación
    /// (`rarezas`).
    pub validez: Validez,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Papel {
    Teclado,
    Raton,
    Consumidor,
    Sistema,
    Mando,
    Panel,
    Pantalla,
    Lapiz,
    Nada,
}

fn papel_de(uso: u32) -> Papel {
    match uso {
        escritorio::RATON | escritorio::PUNTERO => Papel::Raton,
        escritorio::TECLADO | escritorio::NUMERICO => Papel::Teclado,
        usos::CONTROL_CONSUMIDOR => Papel::Consumidor,
        escritorio::SISTEMA => Papel::Sistema,
        escritorio::PALANCA | escritorio::MANDO | escritorio::MULTIEJE | simulacion::VUELO | simulacion::AUTO => Papel::Mando,
        dig::PANEL => Papel::Panel,
        dig::PANTALLA => Papel::Pantalla,
        dig::LAPIZ | dig::DIGITALIZADOR_GENERICO | dig::TECLAS_TABLETA => Papel::Lapiz,
        _ => Papel::Nada,
    }
}

/// Una colección de aplicación que se entiende.
struct Funcion {
    coleccion: u16,
    papel: Papel,
    /// El aparato al que pertenece.
    id: u16,
}

/// Un elemento de un campo de entrada.
#[derive(Clone, Copy)]
struct Elemento {
    campo: usize,
    i: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Destino {
    X,
    Y,
    /// Con cuántos pasos de `PASOS_RUEDA` vale cada cuenta.
    Rueda(i32),
    Panorama(i32),
    Eje(u16),
    Cruz,
    /// Un brazo de una cruz hecha de cuatro botones (0 arriba, 1 abajo, 2
    /// derecha, 3 izquierda).
    BrazoDeCruz(u8),
    Bateria,
}

/// Un elemento que va a un sitio fijo.
struct Ligado {
    de: Elemento,
    funcion: usize,
    a: Destino,
}

/// Lo de un dedo dentro de un informe.
#[derive(Default)]
struct Dedo {
    coleccion: u16,
    punta: Option<Elemento>,
    confianza: Option<Elemento>,
    alcance: Option<Elemento>,
    contacto: Option<Elemento>,
    x: Option<Elemento>,
    y: Option<Elemento>,
    ancho: Option<Elemento>,
    alto: Option<Elemento>,
    presion: Option<Elemento>,
}

/// Los dedos de un informe de un panel o una pantalla.
struct Hoja {
    funcion: usize,
    informe: u8,
    dedos: Vec<Dedo>,
    cuenta: Option<Elemento>,
    reloj: Option<Elemento>,
    botones: Vec<(Elemento, u16)>,
}

/// Lo que se sabe de un panel o pantalla entre un informe y otro.
struct Tacto {
    funcion: usize,
    /// Contactos del instante que se está juntando.
    trama: Vec<Contacto>,
    /// Cuántos faltan de ese instante (reparto en varios informes).
    faltan: u32,
    /// Los últimos dados por enteros.
    puestos: Vec<Contacto>,
    botones: Vec<u16>,
    ultimo: Instante,
}

/// Lo de un lápiz dentro de un informe.
#[derive(Default)]
struct Pluma {
    funcion: usize,
    informe: u8,
    punta: Option<Elemento>,
    alcance: Option<Elemento>,
    borrador: Option<Elemento>,
    invertido: Option<Elemento>,
    boton: Option<Elemento>,
    segundo: Option<Elemento>,
    presion: Option<Elemento>,
    x: Option<Elemento>,
    y: Option<Elemento>,
    inclinacion_x: Option<Elemento>,
    inclinacion_y: Option<Elemento>,
    azimut: Option<Elemento>,
    altitud: Option<Elemento>,
    giro: Option<Elemento>,
    serie: Option<Elemento>,
    bateria: Option<Elemento>,
    ultimo: Option<Lapiz>,
}

/// Un multiplicador de resolución de rueda que hay que encender.
#[derive(Clone, Copy)]
pub struct Multiplicador {
    /// Campo de característica y su elemento.
    pub campo: usize,
    pub elemento: u32,
    coleccion: u16,
    factor: i32,
}

/// Teclas y botones apretados de una función según un número de informe.
struct Pulsadas {
    informe: u8,
    funcion: usize,
    usos: Vec<u32>,
}

pub struct Interprete {
    pub descriptor: Descriptor,
    datos: Datos,
    funciones: Vec<Funcion>,
    ligados: Vec<Ligado>,
    hojas: Vec<Hoja>,
    tactos: Vec<Tacto>,
    plumas: Vec<Pluma>,
    pulsadas: Vec<Pulsadas>,
    ejes: Vec<(usize, u16, i32)>,
    cruces: Vec<(usize, u8)>,
    pub multiplicadores: Vec<Multiplicador>,
    /// Contactos a la vez que dice el aparato; 0 si no lo dice.
    pub maximo_contactos: u8,
    /// El tipo de panel que declara (0 hundible, 1 de presión, 2 sin botón).
    pub tipo_panel: Option<u8>,
    validez: Validez,
}

impl Interprete {
    pub fn nuevo(descriptor: Descriptor, datos: Datos) -> Interprete {
        let validez = datos.validez;
        let mut funciones: Vec<Funcion> = Vec::new();
        for (n, c) in descriptor.colecciones.iter().enumerate() {
            let papel = papel_de(c.uso);
            if c.tipo == APLICACION && c.padre == crate::descriptor::SIN_COLECCION && papel != Papel::Nada {
                funciones.push(Funcion { coleccion: n as u16, papel, id: funciones.len() as u16 });
            }
        }
        // Lo que es parte de otro toma su número.
        let de = |p: Papel| funciones.iter().find(|f| f.papel == p).map(|f| f.id);
        let (teclado, panel) = (de(Papel::Teclado), de(Papel::Panel));
        for f in &mut funciones {
            match f.papel {
                Papel::Consumidor | Papel::Sistema => f.id = teclado.unwrap_or(f.id),
                Papel::Raton => f.id = panel.unwrap_or(f.id),
                _ => {}
            }
        }
        let mut i = Interprete {
            descriptor,
            datos,
            funciones,
            ligados: Vec::new(),
            hojas: Vec::new(),
            tactos: Vec::new(),
            plumas: Vec::new(),
            pulsadas: Vec::new(),
            ejes: Vec::new(),
            cruces: Vec::new(),
            multiplicadores: Vec::new(),
            maximo_contactos: 0,
            tipo_panel: None,
            validez,
        };
        i.preparar_multiplicadores();
        i.preparar_campos();
        i
    }

    fn funcion_de(&self, coleccion: u16) -> Option<usize> {
        let app = self.descriptor.aplicacion(coleccion)?;
        self.funciones.iter().position(|f| f.coleccion == app)
    }

    fn preparar_multiplicadores(&mut self) {
        for (n, c) in self.descriptor.campos.iter().enumerate() {
            if c.tipo != TipoInforme::Caracteristica {
                continue;
            }
            for i in 0..c.cuenta.min(32) {
                if c.uso(i) == Some(escritorio::MULTIPLICADOR) {
                    // Se pondrá al máximo lógico, que vale el máximo físico.
                    let factor = c.fisico_maximo.clamp(1, PASOS_RUEDA);
                    self.multiplicadores.push(Multiplicador { campo: n, elemento: i, coleccion: c.coleccion, factor });
                }
            }
        }
    }

    /// Cuánto vale una cuenta de la rueda de `campo`.
    fn paso_de_rueda(&self, campo: &Campo) -> i32 {
        let factor = self
            .multiplicadores
            .iter()
            .find(|m| self.descriptor.ancestro(campo.coleccion, self.descriptor.uso_de(m.coleccion)) == Some(m.coleccion))
            .map_or(1, |m| m.factor);
        (PASOS_RUEDA / factor).max(1)
    }

    fn preparar_campos(&mut self) {
        let mut ejes_vistos: Vec<(usize, u16)> = Vec::new();
        for n in 0..self.descriptor.campos.len() {
            let c = &self.descriptor.campos[n];
            if c.tipo != TipoInforme::Entrada {
                continue;
            }
            let Some(f) = self.funcion_de(c.coleccion) else { continue };
            let papel = self.funciones[f].papel;
            // Las listas (arrays) son teclas: se leen aparte.
            if !c.es_variable() {
                continue;
            }
            for i in 0..c.cuenta.min(256) {
                let c = &self.descriptor.campos[n];
                let Some(uso) = c.uso(i) else { continue };
                // Hay paneles que declaran constante el número de contacto.
                if c.es_constante() && uso != dig::CONTACTO {
                    continue;
                }
                let de = Elemento { campo: n, i };
                match papel {
                    Papel::Panel | Papel::Pantalla => self.preparar_dedo(f, n, de, uso),
                    // El aro de las tabletas que lo describen como dial.
                    Papel::Lapiz if uso == escritorio::DIAL => {
                        self.ligados.push(Ligado { de, funcion: f, a: Destino::Eje(eje::DIAL) });
                    }
                    Papel::Lapiz => self.preparar_pluma(f, n, de, uso),
                    _ => {
                        let c = &self.descriptor.campos[n];
                        let a = match uso {
                            escritorio::X if papel == Papel::Raton => Destino::X,
                            escritorio::Y if papel == Papel::Raton => Destino::Y,
                            escritorio::RUEDA if papel == Papel::Raton => Destino::Rueda(self.paso_de_rueda(c)),
                            usos::PANORAMA if papel == Papel::Raton => Destino::Panorama(self.paso_de_rueda(c)),
                            usos::BATERIA | dig::BATERIA => Destino::Bateria,
                            _ if papel != Papel::Mando => continue,
                            escritorio::CRUZ => Destino::Cruz,
                            escritorio::CRUZ_ARRIBA => Destino::BrazoDeCruz(0),
                            escritorio::CRUZ_ABAJO => Destino::BrazoDeCruz(1),
                            escritorio::CRUZ_DERECHA => Destino::BrazoDeCruz(2),
                            escritorio::CRUZ_IZQUIERDA => Destino::BrazoDeCruz(3),
                            _ => match codigo_eje(uso) {
                                Some(mut codigo) => {
                                    // El segundo con el mismo uso va aparte.
                                    if ejes_vistos.contains(&(f, codigo)) {
                                        codigo = eje::GENERICO + ejes_vistos.iter().filter(|e| e.0 == f).count() as u16;
                                    }
                                    ejes_vistos.push((f, codigo));
                                    Destino::Eje(codigo)
                                }
                                None => continue,
                            },
                        };
                        self.ligados.push(Ligado { de, funcion: f, a });
                    }
                }
            }
        }
        for f in 0..self.funciones.len() {
            if matches!(self.funciones[f].papel, Papel::Panel | Papel::Pantalla) {
                self.tactos.push(Tacto {
                    funcion: f,
                    trama: Vec::new(),
                    faltan: 0,
                    puestos: Vec::new(),
                    botones: Vec::new(),
                    ultimo: Instante::ahora(),
                });
            }
        }
    }

    fn preparar_dedo(&mut self, f: usize, campo: usize, de: Elemento, uso: u32) {
        let c = &self.descriptor.campos[campo];
        let (id, coleccion) = (c.id, self.descriptor.ancestro(c.coleccion, dig::DEDO));
        let h = match self.hojas.iter().position(|h| h.funcion == f && h.informe == id) {
            Some(h) => h,
            None => {
                self.hojas.push(Hoja {
                    funcion: f,
                    informe: id,
                    dedos: Vec::new(),
                    cuenta: None,
                    reloj: None,
                    botones: Vec::new(),
                });
                self.hojas.len() - 1
            }
        };
        let hoja = &mut self.hojas[h];
        match uso {
            dig::CUENTA => hoja.cuenta = Some(de),
            dig::RELOJ => hoja.reloj = Some(de),
            _ if usos::pagina(uso) == pag::BOTON => {
                // En un panel de precisión: el 1 es el de la superficie, el 2 el
                // primario de fuera y el 3 el secundario.
                let codigo = if usos::id(uso) == 3 { boton::DERECHO } else { boton::IZQUIERDO };
                hoja.botones.push((de, codigo));
            }
            _ => {
                let coleccion = coleccion.unwrap_or(crate::descriptor::SIN_COLECCION);
                let d = match hoja.dedos.iter().position(|d| d.coleccion == coleccion) {
                    Some(d) => d,
                    None if hoja.dedos.len() < MAX_CONTACTOS => {
                        hoja.dedos.push(Dedo { coleccion, ..Dedo::default() });
                        hoja.dedos.len() - 1
                    }
                    None => return,
                };
                let dedo = &mut hoja.dedos[d];
                let lugar = match uso {
                    dig::PUNTA => &mut dedo.punta,
                    dig::CONFIANZA => &mut dedo.confianza,
                    dig::EN_ALCANCE => &mut dedo.alcance,
                    dig::CONTACTO => &mut dedo.contacto,
                    escritorio::X => &mut dedo.x,
                    escritorio::Y => &mut dedo.y,
                    dig::ANCHO => &mut dedo.ancho,
                    dig::ALTO => &mut dedo.alto,
                    dig::PRESION => &mut dedo.presion,
                    _ => return,
                };
                // Si se repite (centro y punta del dedo), vale el primero.
                lugar.get_or_insert(de);
            }
        }
    }

    fn preparar_pluma(&mut self, f: usize, campo: usize, de: Elemento, uso: u32) {
        let id = self.descriptor.campos[campo].id;
        let p = match self.plumas.iter().position(|p| p.funcion == f && p.informe == id) {
            Some(p) => p,
            None => {
                self.plumas.push(Pluma { funcion: f, informe: id, ..Pluma::default() });
                self.plumas.len() - 1
            }
        };
        let p = &mut self.plumas[p];
        let lugar = match uso {
            dig::PUNTA => &mut p.punta,
            dig::EN_ALCANCE => &mut p.alcance,
            dig::BORRADOR => &mut p.borrador,
            dig::INVERTIDO => &mut p.invertido,
            dig::BOTON_CUERPO => &mut p.boton,
            dig::SEGUNDO_BOTON_CUERPO => &mut p.segundo,
            dig::PRESION => &mut p.presion,
            escritorio::X => &mut p.x,
            escritorio::Y => &mut p.y,
            dig::INCLINACION_X => &mut p.inclinacion_x,
            dig::INCLINACION_Y => &mut p.inclinacion_y,
            dig::AZIMUT => &mut p.azimut,
            dig::ALTITUD => &mut p.altitud,
            dig::GIRO => &mut p.giro,
            dig::SERIE => &mut p.serie,
            dig::BATERIA | usos::BATERIA => &mut p.bateria,
            _ => return,
        };
        lugar.get_or_insert(de);
    }

    /// Si hay algo que este intérprete sabe usar.
    pub fn util(&self) -> bool {
        !self.funciones.is_empty()
    }

    pub fn datos(&self) -> &Datos {
        &self.datos
    }

    /// Los aparatos, con lo que declaran sus campos. Las luces, la batería y la
    /// fuerza las completa quien manda al aparato.
    pub fn aparatos(&self) -> Vec<InfoAparato> {
        let mut salida: Vec<InfoAparato> = Vec::new();
        for (f, funcion) in self.funciones.iter().enumerate() {
            let p = match salida.iter().position(|a| a.id == funcion.id) {
                Some(p) => p,
                None => {
                    salida.push(InfoAparato {
                        id: funcion.id,
                        clase: 0,
                        nombre: self.datos.nombre.clone(),
                        fabricante: self.datos.fabricante,
                        producto: self.datos.producto,
                        version: self.datos.version,
                        conexion: self.datos.conexion,
                        ruta: self.datos.ruta.clone(),
                        capacidades: Capacidades::default(),
                    });
                    salida.len() - 1
                }
            };
            let a = &mut salida[p];
            a.clase |= self.clase_de(funcion);
            self.capacidades(f, &mut a.capacidades);
        }
        salida
    }

    fn clase_de(&self, f: &Funcion) -> u32 {
        match f.papel {
            Papel::Teclado => clase::TECLADO,
            // El ratón de respaldo de un panel no lo hace ratón.
            Papel::Raton => {
                if self.funciones.iter().any(|g| g.papel == Papel::Panel) { 0 } else { clase::RATON }
            }
            Papel::Consumidor | Papel::Sistema => clase::MULTIMEDIA,
            Papel::Panel => clase::PANEL,
            Papel::Pantalla => clase::PANTALLA,
            Papel::Lapiz => {
                if self.descriptor.uso_de(f.coleccion) == dig::LAPIZ { clase::LAPIZ } else { clase::TABLETA | clase::LAPIZ }
            }
            Papel::Mando => {
                let volante = self.descriptor.campos.iter().any(|c| {
                    self.descriptor.aplicacion(c.coleccion) == Some(f.coleccion) && c.elemento(simulacion::DIRECCION).is_some()
                });
                if volante {
                    clase::VOLANTE
                } else if self.descriptor.uso_de(f.coleccion) == escritorio::MANDO {
                    clase::MANDO
                } else {
                    clase::PALANCA
                }
            }
            Papel::Nada => 0,
        }
    }

    fn capacidades(&self, f: usize, c: &mut Capacidades) {
        let funcion = &self.funciones[f];
        for campo in &self.descriptor.campos {
            if self.descriptor.aplicacion(campo.coleccion) != Some(funcion.coleccion) {
                continue;
            }
            for i in 0..campo.cuenta.min(256) {
                let Some(uso) = campo.uso(i) else { continue };
                if campo.tipo == TipoInforme::Salida && usos::pagina(uso) == pag::LED {
                    c.luces |= bit_de_luz(uso);
                }
                if campo.tipo == TipoInforme::Entrada && usos::pagina(uso) == pag::BOTON && campo.es_variable() {
                    let codigo = codigo_boton(funcion.papel, uso);
                    if !c.botones.contains(&codigo) {
                        c.botones.push(codigo);
                    }
                }
            }
        }
        for l in self.ligados.iter().filter(|l| l.funcion == f) {
            let campo = &self.descriptor.campos[l.de.campo];
            match l.a {
                Destino::Eje(codigo) => c.ejes.push(InfoEje {
                    eje: codigo,
                    minimo: campo.minimo,
                    maximo: campo.maximo,
                    zona_muerta: 0,
                    resolucion: resolucion(campo),
                }),
                Destino::Cruz | Destino::BrazoDeCruz(_) if !c.ejes.iter().any(|e| e.eje == eje::CRUZ_X) => {
                    for codigo in [eje::CRUZ_X, eje::CRUZ_Y] {
                        c.ejes.push(InfoEje { eje: codigo, minimo: -1, maximo: 1, zona_muerta: 0, resolucion: 0 });
                    }
                }
                Destino::X | Destino::Y if !campo.es_relativo() => {
                    let s = c.superficie.get_or_insert_with(Superficie::default);
                    let e = InfoEje {
                        eje: if l.a == Destino::X { eje::X } else { eje::Y },
                        minimo: campo.minimo,
                        maximo: campo.maximo,
                        zona_muerta: 0,
                        resolucion: resolucion(campo),
                    };
                    if l.a == Destino::X { s.x = e } else { s.y = e }
                }
                Destino::Bateria => c.bateria = true,
                _ => {}
            }
        }
        for hoja in self.hojas.iter().filter(|h| h.funcion == f) {
            let Some(dedo) = hoja.dedos.first() else { continue };
            c.contactos = c.contactos.max(if self.maximo_contactos != 0 {
                self.maximo_contactos
            } else {
                hoja.dedos.len().min(255) as u8
            });
            c.tamano |= dedo.ancho.is_some() && dedo.alto.is_some();
            c.presion |= dedo.presion.is_some();
            if let (Some(x), Some(y)) = (dedo.x, dedo.y) {
                c.superficie = Some(self.superficie(x, y));
            }
        }
        if funcion.papel == Papel::Panel {
            let botones: Vec<u16> = self.hojas.iter().filter(|h| h.funcion == f).flat_map(|h| h.botones.iter().map(|b| b.1)).collect();
            c.clickpad = match self.tipo_panel {
                Some(t) => t < 2,
                None => botones.len() == 1,
            };
        }
        for p in self.plumas.iter().filter(|p| p.funcion == f) {
            if let (Some(x), Some(y)) = (p.x, p.y) {
                c.superficie = Some(self.superficie(x, y));
            }
            c.presion |= p.presion.is_some();
            c.inclinacion |= p.inclinacion_x.is_some();
            c.bateria |= p.bateria.is_some();
        }
    }

    fn superficie(&self, x: Elemento, y: Elemento) -> Superficie {
        let eje_de = |e: Elemento, codigo| {
            let c = &self.descriptor.campos[e.campo];
            InfoEje { eje: codigo, minimo: c.minimo, maximo: c.maximo, zona_muerta: 0, resolucion: resolucion(c) }
        };
        Superficie { x: eje_de(x, eje::X), y: eje_de(y, eje::Y) }
    }

    fn leer(&self, e: Option<Elemento>, cuerpo: &[u8]) -> Option<i32> {
        let e = e?;
        informe::valor(self.descriptor.campos.get(e.campo)?, cuerpo, e.i)
    }

    /// El valor de 0 a 65535 según su rango.
    fn fraccion(&self, e: Option<Elemento>, cuerpo: &[u8]) -> Option<u16> {
        let v = self.leer(e, cuerpo)?;
        let c = &self.descriptor.campos[e?.campo];
        let rango = i64::from(c.maximo) - i64::from(c.minimo);
        if rango <= 0 {
            return Some(0);
        }
        Some(((i64::from(v) - i64::from(c.minimo)).clamp(0, rango) * 65535 / rango) as u16)
    }

    /// Un informe de entrada entero, con su byte de número si los hay.
    pub fn informe(&mut self, bytes: &[u8], ahora: Instante, salida: &mut Salida) {
        let Some((id, cuerpo)) = informe::cuerpo(&self.descriptor, bytes) else { return };
        for h in 0..self.hojas.len() {
            if self.hojas[h].informe == id {
                self.tactil(h, cuerpo, ahora, salida);
            }
        }
        for p in 0..self.plumas.len() {
            if self.plumas[p].informe == id {
                self.lapiz(p, cuerpo, salida);
            }
        }
        self.teclas_y_botones(id, cuerpo, salida);
        self.ejes_y_punteros(id, cuerpo, salida);
    }

    fn teclas_y_botones(&mut self, id: u8, cuerpo: &[u8], salida: &mut Salida) {
        // Lo apretado según este informe, por función; `None`: no se sabe.
        let mut ahora: Vec<(usize, Option<Vec<u32>>)> = Vec::new();
        for c in &self.descriptor.campos {
            if c.tipo != TipoInforme::Entrada || c.id != id || c.es_constante() {
                continue;
            }
            let Some(f) = self.funcion_de(c.coleccion) else { continue };
            let papel = self.funciones[f].papel;
            // En un lápiz solo cuentan las teclas de la tableta.
            let de_boton = c.usos.iter().any(|&(desde, _)| usos::pagina(desde) == pag::BOTON);
            if matches!(papel, Papel::Panel | Papel::Pantalla) || (papel == Papel::Lapiz && !de_boton) {
                continue;
            }
            // En una lista lo dice cada valor; en uno variable, cada uso.
            let es_boton = |u: u32| match usos::pagina(u) {
                pag::TECLADO | pag::CONSUMIDOR => u != usos::PANORAMA,
                pag::BOTON => true,
                // Las de sistema: apagar, dormir, menús y pantallas. En medio
                // (0x90 a 0x93) está la cruz de cuatro botones, que es un eje.
                pag::ESCRITORIO => matches!(usos::id(u), 0x81..=0x8f | 0xa0..=0xb7),
                _ => false,
            };
            if !c.usos.iter().any(|&(desde, hasta)| es_boton(desde) || es_boton(hasta)) {
                continue;
            }
            let p = match ahora.iter().position(|a| a.0 == f) {
                Some(p) => p,
                None => {
                    ahora.push((f, Some(Vec::new())));
                    ahora.len() - 1
                }
            };
            for i in 0..c.cuenta.min(1024) {
                let Some(v) = informe::valor(c, cuerpo, i) else { break };
                let uso = if c.es_variable() {
                    c.uso(i).filter(|_| v != 0)
                } else if (c.minimo..=c.maximo).contains(&v) {
                    c.uso_numero(v.wrapping_sub(c.minimo) as u32)
                } else {
                    None
                };
                let Some(uso) = uso.filter(|u| usos::id(*u) != 0) else { continue };
                if uso == usos::TECLAS_DE_MAS {
                    ahora[p].1 = None;
                }
                if let Some(lista) = &mut ahora[p].1
                    && es_boton(uso)
                    && !lista.contains(&uso)
                    && lista.len() < MAX_PULSADAS
                {
                    lista.push(uso);
                }
            }
        }
        for (f, lista) in ahora {
            let Some(lista) = lista else { continue };
            let p = match self.pulsadas.iter().position(|p| p.informe == id && p.funcion == f) {
                Some(p) => p,
                None => {
                    self.pulsadas.push(Pulsadas { informe: id, funcion: f, usos: Vec::new() });
                    self.pulsadas.len() - 1
                }
            };
            let funcion = &self.funciones[f];
            let antes = &self.pulsadas[p].usos;
            for &u in antes.iter().filter(|u| !lista.contains(u)) {
                salida.push((funcion.id, pulsacion(funcion.papel, u, false)));
            }
            for &u in lista.iter().filter(|u| !antes.contains(u)) {
                salida.push((funcion.id, pulsacion(funcion.papel, u, true)));
            }
            self.pulsadas[p].usos = lista;
        }
    }

    fn ejes_y_punteros(&mut self, id: u8, cuerpo: &[u8], salida: &mut Salida) {
        #[derive(Clone, Copy, Default)]
        struct Junto {
            dx: i32,
            dy: i32,
            vertical: i32,
            horizontal: i32,
            x: Option<i32>,
            y: Option<i32>,
        }
        let mut juntos = alloc::vec![Junto::default(); self.funciones.len()];
        // Cruces hechas de botones: un bit por brazo.
        let mut brazos: Vec<(usize, u8)> = Vec::new();
        for l in &self.ligados {
            let c = &self.descriptor.campos[l.de.campo];
            if c.id != id {
                continue;
            }
            let Some(v) = informe::valor(c, cuerpo, l.de.i) else { continue };
            let j = &mut juntos[l.funcion];
            match l.a {
                Destino::X if c.es_relativo() => j.dx = j.dx.saturating_add(v),
                Destino::Y if c.es_relativo() => j.dy = j.dy.saturating_add(v),
                Destino::X => j.x = Some(v),
                Destino::Y => j.y = Some(v),
                Destino::Rueda(paso) => j.vertical = j.vertical.saturating_add(v.saturating_mul(paso)),
                Destino::Panorama(paso) => j.horizontal = j.horizontal.saturating_add(v.saturating_mul(paso)),
                Destino::Eje(codigo) => {
                    cambiar_eje(&mut self.ejes, l.funcion, self.funciones[l.funcion].id, codigo, v, salida);
                }
                Destino::Cruz => {
                    let (x, y) = direccion_de_cruz(v, c.minimo, c.maximo);
                    cambiar_eje(&mut self.ejes, l.funcion, self.funciones[l.funcion].id, eje::CRUZ_X, x, salida);
                    cambiar_eje(&mut self.ejes, l.funcion, self.funciones[l.funcion].id, eje::CRUZ_Y, y, salida);
                }
                Destino::BrazoDeCruz(brazo) => {
                    let bit = if v != 0 { 1u8 << brazo } else { 0 };
                    match brazos.iter_mut().find(|b| b.0 == l.funcion) {
                        Some(b) => b.1 |= bit,
                        None => brazos.push((l.funcion, bit)),
                    }
                }
                Destino::Bateria => {
                    let rango = i64::from(c.maximo) - i64::from(c.minimo);
                    if rango > 0 {
                        let p = ((i64::from(v) - i64::from(c.minimo)).clamp(0, rango) * 100 / rango) as u8;
                        salida.push((self.funciones[l.funcion].id, Suceso::Bateria { porcentaje: Some(p), cargando: None }));
                    }
                }
            }
        }
        for (f, bits) in brazos {
            if self.cruces.iter().any(|c| c.0 == f && c.1 == bits) {
                continue;
            }
            self.cruces.retain(|c| c.0 != f);
            self.cruces.push((f, bits));
            let x = i32::from(bits & 4 != 0) - i32::from(bits & 8 != 0);
            let y = i32::from(bits & 2 != 0) - i32::from(bits & 1 != 0);
            cambiar_eje(&mut self.ejes, f, self.funciones[f].id, eje::CRUZ_X, x, salida);
            cambiar_eje(&mut self.ejes, f, self.funciones[f].id, eje::CRUZ_Y, y, salida);
        }
        for (f, j) in juntos.into_iter().enumerate() {
            let aparato = self.funciones[f].id;
            if j.dx != 0 || j.dy != 0 {
                salida.push((aparato, Suceso::Movimiento { dx: j.dx, dy: j.dy }));
            }
            if j.vertical != 0 || j.horizontal != 0 {
                salida.push((aparato, Suceso::Rueda { vertical: j.vertical, horizontal: j.horizontal }));
            }
            if let (Some(x), Some(y)) = (j.x, j.y) {
                salida.push((aparato, Suceso::Posicion { x, y }));
            }
        }
    }

    fn contacto(&self, d: &Dedo, n: usize, pantalla: bool, cuerpo: &[u8]) -> Option<(Contacto, bool)> {
        let bit = |e| self.leer(e, cuerpo).map(|v| v != 0);
        let (punta, alcance, confianza) = (bit(d.punta), bit(d.alcance), bit(d.confianza));
        let tocando = match self.validez {
            Validez::Punta => punta.or(alcance).or(confianza).unwrap_or(true),
            Validez::Alcance => alcance.unwrap_or(false),
            Validez::Confianza => confianza.unwrap_or(false),
        };
        let (x, y) = (self.leer(d.x, cuerpo)?, self.leer(d.y, cuerpo)?);
        let cerca = pantalla && !tocando && alcance == Some(true);
        let lado = |e: Option<Elemento>, eje_de: Option<Elemento>| match (e, eje_de, self.leer(e, cuerpo)) {
            (Some(e), Some(p), Some(v)) => a_unidades_de(&self.descriptor.campos[e.campo], &self.descriptor.campos[p.campo], v),
            _ => 0,
        };
        let c = Contacto {
            id: self.leer(d.contacto, cuerpo).map_or(n as u32, |v| v as u32),
            x,
            y,
            presion: self.fraccion(d.presion, cuerpo).unwrap_or(0),
            ancho: lado(d.ancho, d.x),
            alto: lado(d.alto, d.y),
            tocando,
            confianza: self.validez == Validez::Confianza || confianza.unwrap_or(true),
        };
        Some((c, tocando || cerca))
    }

    fn tactil(&mut self, h: usize, cuerpo: &[u8], ahora: Instante, salida: &mut Salida) {
        let hoja = &self.hojas[h];
        let Some(t) = self.tactos.iter().position(|t| t.funcion == hoja.funcion) else { return };
        let funcion = &self.funciones[hoja.funcion];
        let (aparato, pantalla) = (funcion.id, funcion.papel == Papel::Pantalla);

        let mut apretados: Vec<u16> = Vec::new();
        for &(e, codigo) in &hoja.botones {
            if self.leer(Some(e), cuerpo).is_some_and(|v| v != 0) && !apretados.contains(&codigo) {
                apretados.push(codigo);
            }
        }
        let cuenta = hoja.cuenta.and_then(|e| self.leer(Some(e), cuerpo));
        let reloj_us = self.leer(hoja.reloj, cuerpo).map(|v| (v as u32).wrapping_mul(100));
        let estado = &self.tactos[t];
        // Con cuenta: el primer informe de un instante la trae y los que
        // completan el reparto traen 0.
        let (cuantos, empieza) = match cuenta {
            Some(n) if n > 0 => (n as usize, true),
            Some(_) => (estado.faltan as usize, false),
            None => (hoja.dedos.len(), false),
        };
        let leidos: Vec<(Contacto, bool)> = hoja
            .dedos
            .iter()
            .take(cuantos)
            .enumerate()
            .filter_map(|(n, d)| self.contacto(d, n, pantalla, cuerpo))
            .collect();
        let en_informe = hoja.dedos.len().min(cuantos);
        let hay_botones = !hoja.botones.is_empty();

        let estado = &mut self.tactos[t];
        let entero = match cuenta {
            Some(_) => {
                if empieza {
                    estado.trama.clear();
                    estado.faltan = cuantos.min(MAX_CONTACTOS) as u32;
                }
                for (c, esta) in leidos {
                    estado.trama.retain(|o| o.id != c.id);
                    if esta && estado.trama.len() < MAX_CONTACTOS {
                        estado.trama.push(c);
                    }
                }
                estado.faltan = estado.faltan.saturating_sub(en_informe as u32);
                (estado.faltan == 0).then(|| core::mem::take(&mut estado.trama))
            }
            // Sin cuenta, cada informe cambia los contactos que nombra.
            None => {
                let mut ahora_puestos = estado.puestos.clone();
                for (c, esta) in leidos {
                    ahora_puestos.retain(|o| o.id != c.id);
                    if esta && ahora_puestos.len() < MAX_CONTACTOS {
                        ahora_puestos.push(c);
                    }
                }
                Some(ahora_puestos)
            }
        };
        estado.ultimo = ahora;
        if let Some(dedos) = entero {
            if !(dedos.is_empty() && estado.puestos.is_empty()) {
                salida.push((aparato, Suceso::Contactos { dedos: dedos.clone(), reloj_us }));
            }
            estado.puestos = dedos;
        }
        if hay_botones {
            for &c in estado.botones.iter().filter(|c| !apretados.contains(c)) {
                salida.push((aparato, Suceso::Boton { codigo: c, presionado: false }));
            }
            for &c in apretados.iter().filter(|c| !estado.botones.contains(c)) {
                salida.push((aparato, Suceso::Boton { codigo: c, presionado: true }));
            }
            estado.botones = apretados;
        }
    }

    fn lapiz(&mut self, p: usize, cuerpo: &[u8], salida: &mut Salida) {
        let pluma = &self.plumas[p];
        let aparato = self.funciones[pluma.funcion].id;
        let bit = |e| self.leer(e, cuerpo).is_some_and(|v| v != 0);
        let angulo = |e: Option<Elemento>| {
            e.and_then(|e| self.leer(Some(e), cuerpo).map(|v| centesimas_de_grado(&self.descriptor.campos[e.campo], v)))
        };
        if let Some(v) = self.leer(pluma.bateria, cuerpo) {
            let porcentaje = self.fraccion(pluma.bateria, cuerpo).map(|f| (u32::from(f) * 100 / 65535) as u8);
            if v > 0 {
                salida.push((aparato, Suceso::Bateria { porcentaje, cargando: None }));
            }
        }
        // Un informe sin posición (solo batería) no dice nada del lápiz.
        let (Some(x), Some(y)) = (self.leer(pluma.x, cuerpo), self.leer(pluma.y, cuerpo)) else { return };
        let borrando = bit(pluma.borrador);
        let tocando = bit(pluma.punta) || borrando;
        // Quien no da la inclinación puede dar acimut y altitud.
        let (mut inclinacion_x, mut inclinacion_y) = (angulo(pluma.inclinacion_x), angulo(pluma.inclinacion_y));
        if inclinacion_x.is_none()
            && inclinacion_y.is_none()
            && let (Some(a), Some(h)) = (angulo(pluma.azimut), angulo(pluma.altitud))
        {
            let (tx, ty) = inclinacion_de(a, h);
            (inclinacion_x, inclinacion_y) = (Some(tx), Some(ty));
        }
        let estado = Lapiz {
            x,
            y,
            presion: if tocando { self.fraccion(pluma.presion, cuerpo).unwrap_or(0) } else { 0 },
            inclinacion_x: inclinacion_x.unwrap_or(0).clamp(-9000, 9000) as i16,
            inclinacion_y: inclinacion_y.unwrap_or(0).clamp(-9000, 9000) as i16,
            giro: angulo(pluma.giro).map_or(0, |g| g.rem_euclid(36000) as u16),
            cerca: if pluma.alcance.is_some() { bit(pluma.alcance) } else { tocando },
            tocando,
            borrador: borrando || bit(pluma.invertido),
            botones: u8::from(bit(pluma.boton)) | u8::from(bit(pluma.segundo)) << 1,
            serie: self.leer(pluma.serie, cuerpo).map_or(0, |v| u64::from(v as u32)),
        };
        let pluma = &mut self.plumas[p];
        if pluma.ultimo != Some(estado) && (estado.cerca || pluma.ultimo.is_some_and(|u| u.cerca)) {
            salida.push((aparato, Suceso::Lapiz(estado)));
            pluma.ultimo = Some(estado);
        }
    }

    pub fn proximo_plazo(&self) -> Option<Instante> {
        self.tactos.iter().filter(|t| !t.puestos.is_empty()).map(|t| t.ultimo.mas(SOLTAR_CONTACTOS)).min()
    }

    pub fn vencer(&mut self, ahora: Instante, salida: &mut Salida) {
        for t in &mut self.tactos {
            if !t.puestos.is_empty() && ahora >= t.ultimo.mas(SOLTAR_CONTACTOS) {
                t.puestos.clear();
                t.trama.clear();
                t.faltan = 0;
                salida.push((self.funciones[t.funcion].id, Suceso::Contactos { dedos: Vec::new(), reloj_us: None }));
            }
        }
    }

    /// Suelta todo lo que se daba por puesto (el aparato se reinició).
    pub fn olvidar(&mut self, salida: &mut Salida) {
        for f in &self.funciones {
            if !salida.iter().any(|s| s.0 == f.id && s.1 == Suceso::Perdidos) {
                salida.push((f.id, Suceso::Perdidos));
            }
        }
        self.pulsadas.clear();
        self.ejes.clear();
        self.cruces.clear();
        for t in &mut self.tactos {
            t.trama.clear();
            t.puestos.clear();
            t.botones.clear();
            t.faltan = 0;
        }
        for p in &mut self.plumas {
            p.ultimo = None;
        }
    }

    /// Los informes de salida que dejan las luces del aparato `id` como `luces`.
    pub fn informes_de_luces(&self, id: u16, luces: u32) -> Vec<(u8, Vec<u8>)> {
        let mut informes: Vec<(u8, Vec<u8>)> = Vec::new();
        for c in &self.descriptor.campos {
            if c.tipo != TipoInforme::Salida || !c.usos.iter().any(|r| usos::pagina(r.0) == pag::LED) {
                continue;
            }
            if self.funcion_de(c.coleccion).is_none_or(|f| self.funciones[f].id != id) {
                continue;
            }
            let p = match informes.iter().position(|i| i.0 == c.id) {
                Some(p) => p,
                None => {
                    let Some(vacio) = informe::vacio(&self.descriptor, TipoInforme::Salida, c.id) else { continue };
                    informes.push((c.id, vacio));
                    informes.len() - 1
                }
            };
            let inicio = usize::from(self.descriptor.numerados);
            let Some(cuerpo) = informes[p].1.get_mut(inicio..) else { continue };
            for i in 0..c.cuenta.min(64) {
                if let Some(u) = c.uso(i).filter(|u| usos::pagina(*u) == pag::LED) {
                    informe::poner_valor(c, cuerpo, i, i32::from(luces & bit_de_luz(u) != 0));
                }
            }
        }
        informes
    }
}

/// El bit de `luz::*` de un uso de la página de luces: los cinco primeros van en
/// el mismo orden.
fn bit_de_luz(uso: u32) -> u32 {
    match usos::id(uso) {
        n @ 1..=5 => 1 << (n - 1),
        _ => 0,
    }
}

fn codigo_boton(papel: Papel, uso: u32) -> u16 {
    let n = usos::id(uso);
    if papel == Papel::Mando { boton::GENERICO.saturating_add(n) } else { n }
}

fn pulsacion(papel: Papel, uso: u32, presionado: bool) -> Suceso {
    if usos::pagina(uso) == pag::BOTON {
        Suceso::Boton { codigo: codigo_boton(papel, uso), presionado }
    } else {
        Suceso::Tecla { pagina: usos::pagina(uso), uso: usos::id(uso), presionada: presionado }
    }
}

fn codigo_eje(uso: u32) -> Option<u16> {
    Some(match uso {
        escritorio::X => eje::X,
        escritorio::Y => eje::Y,
        escritorio::Z => eje::Z,
        escritorio::RX => eje::RX,
        escritorio::RY => eje::RY,
        escritorio::RZ => eje::RZ,
        escritorio::DESLIZADOR | simulacion::POTENCIA => eje::DESLIZADOR,
        escritorio::DIAL => eje::DIAL,
        escritorio::RUEDA => eje::RUEDA,
        simulacion::DIRECCION => eje::DIRECCION,
        simulacion::ACELERADOR => eje::ACELERADOR,
        simulacion::FRENO => eje::FRENO,
        simulacion::EMBRAGUE => eje::EMBRAGUE,
        simulacion::TIMON => eje::TIMON,
        _ => return None,
    })
}

fn cambiar_eje(ejes: &mut Vec<(usize, u16, i32)>, f: usize, aparato: u16, codigo: u16, valor: i32, salida: &mut Salida) {
    match ejes.iter_mut().find(|e| e.0 == f && e.1 == codigo) {
        Some(e) if e.2 == valor => return,
        Some(e) => e.2 = valor,
        None => ejes.push((f, codigo, valor)),
    }
    salida.push((aparato, Suceso::Eje { eje: codigo, valor }));
}

/// La cruz (*hat switch*) da un número de 4 u 8 direcciones, desde arriba y en
/// el sentido del reloj; fuera de rango es suelta.
fn direccion_de_cruz(v: i32, minimo: i32, maximo: i32) -> (i32, i32) {
    const OCHO: [(i32, i32); 8] = [(0, -1), (1, -1), (1, 0), (1, 1), (0, 1), (-1, 1), (-1, 0), (-1, -1)];
    if v < minimo || v > maximo {
        return (0, 0);
    }
    let n = i64::from(maximo) - i64::from(minimo) + 1;
    let paso = if n == 4 { 2 } else { 1 };
    let cual = usize::try_from((i64::from(v) - i64::from(minimo)) * paso).unwrap_or(usize::MAX);
    OCHO.get(cual).copied().unwrap_or((0, 0))
}

/// Unidades lógicas por milímetro, si el campo dice cuánto mide (6.2.2.7).
fn resolucion(c: &Campo) -> i32 {
    // Longitud en centímetros (0x11) o en pulgadas (0x13): décimas de mm.
    let decimas: i128 = match c.unidad & 0xffff {
        0x11 => 100,
        0x13 => 254,
        _ => return 0,
    };
    let fisico = i128::from(c.fisico_maximo) - i128::from(c.fisico_minimo);
    let logico = i128::from(c.maximo) - i128::from(c.minimo);
    if fisico <= 0 || logico <= 0 {
        return 0;
    }
    let potencia = 10i128.pow(u32::from(c.exponente.unsigned_abs().min(12)));
    let (arriba, abajo) = if c.exponente < 0 {
        (logico * 10 * potencia, fisico * decimas)
    } else {
        (logico * 10, fisico * decimas * potencia)
    };
    i32::try_from(arriba / abajo.max(1)).unwrap_or(0)
}

/// Un ángulo de un lápiz en centésimas de grado.
fn centesimas_de_grado(c: &Campo, v: i32) -> i32 {
    let rango = i64::from(c.maximo) - i64::from(c.minimo);
    if rango <= 0 {
        return 0;
    }
    let fisico = i64::from(c.fisico_minimo)
        + (i64::from(v) - i64::from(c.minimo)) * (i64::from(c.fisico_maximo) - i64::from(c.fisico_minimo)) / rango;
    let potencia = 10i64.pow(u32::from(c.exponente.unsigned_abs().min(9)));
    // En radianes (0x12) hay que pasar a grados; si no, ya son grados.
    let por_cien: i64 = if c.unidad & 0xffff == 0x12 { 5730 } else { 100 };
    let v = i128::from(fisico) * i128::from(por_cien);
    let v = if c.exponente < 0 { v / i128::from(potencia) } else { v * i128::from(potencia) };
    v.clamp(i128::from(i32::MIN), i128::from(i32::MAX)) as i32
}

/// La inclinación en X e Y, en centésimas de grado, a partir del acimut
/// (antihorario desde arriba del digitalizador) y la altitud sobre la
/// superficie. La especificación no dice dónde está el cero del acimut: se toma
/// el eje Y, como hacen los paneles con la orientación de un contacto.
fn inclinacion_de(acimut: i32, altitud: i32) -> (i32, i32) {
    let (a, h) = (f64::from(acimut) / 100.0, (f64::from(altitud) / 100.0).clamp(-90.0, 90.0));
    let (h, z) = (seno(90.0 - h.abs()), seno(h.abs()));
    // X hacia la derecha; Y hacia quien dibuja.
    let (dx, dy) = (-seno(a) * h, -seno(a + 90.0) * h);
    let angulo = |d: f64| {
        let (lado, signo) = if d < 0.0 { (-d, -1.0) } else { (d, 1.0) };
        let g = if lado <= z { arco_tangente(if z > 0.0 { lado / z } else { 0.0 }) } else { 90.0 - arco_tangente(z / lado) };
        (signo * g * 100.0) as i32
    };
    (angulo(dx), angulo(dy))
}

/// Seno de un ángulo en grados, por su serie (error menor que 0,001).
pub(crate) fn seno(grados: f64) -> f64 {
    let mut g = grados % 360.0;
    if g > 180.0 {
        g -= 360.0;
    } else if g < -180.0 {
        g += 360.0;
    }
    if g > 90.0 {
        g = 180.0 - g;
    } else if g < -90.0 {
        g = -180.0 - g;
    }
    let x = g * core::f64::consts::PI / 180.0;
    let q = x * x;
    x * (1.0 - q / 6.0 * (1.0 - q / 20.0 * (1.0 - q / 42.0 * (1.0 - q / 72.0))))
}

/// Arco tangente en grados de un valor entre 0 y 1 (error menor que 0,1°).
pub(crate) fn arco_tangente(t: f64) -> f64 {
    45.0 * t + t * (1.0 - t) * (14.02 + 3.8 * t)
}

/// Un ancho o alto de contacto en las unidades de la posición, si los dos dicen
/// cuánto miden en la misma unidad.
fn a_unidades_de(lado: &Campo, posicion: &Campo, v: i32) -> i32 {
    let rango = |c: &Campo| (i64::from(c.maximo) - i64::from(c.minimo), i64::from(c.fisico_maximo) - i64::from(c.fisico_minimo));
    let ((ll, lf), (pl, pf)) = (rango(lado), rango(posicion));
    if lado.unidad != posicion.unidad || lado.exponente != posicion.exponente || ll <= 0 || pf <= 0 || lf <= 0 {
        return v;
    }
    let r = i128::from(v) * i128::from(lf) * i128::from(pl) / (i128::from(ll) * i128::from(pf));
    r.clamp(0, i128::from(i32::MAX)) as i32
}
