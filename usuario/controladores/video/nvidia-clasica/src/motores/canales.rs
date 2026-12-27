//! Los canales del motor de gráficos: cada uno con su espacio de direcciones,
//! su contexto, su anillo de órdenes y su semáforo, todos en la lista de PFIFO
//! del motor. Aquí también se lee por qué se paró uno. Registros: I-128.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::pci::mmio::Registros;
use controlador::{Causa, Fallo, espera};

use crate::chip::{Chip, Familia};
use crate::copias::{self, Copias, Miembro};
use crate::mem::{self, Vram};
use crate::motores::contexto::{Comunes, Contexto};
use crate::motores::gr::Graficos;
use crate::motores::mmu::{self, Espacio, Permisos};

/// Desplazamientos dentro del bloque de un canal.
const INSTANCIA: u64 = 0x0_0000;
const SEMAFORO: u64 = 0x0_1000;
const GPFIFO: u64 = 0x0_2000;
const EMPUJE: u64 = 0x1_0000;
const LARGO_EMPUJE: u64 = 0x2_0000;
const BLOQUE: u64 = EMPUJE + LARGO_EMPUJE;
/// Dónde ve cada canal su bloque.
const VIRTUAL: u64 = 0x0010_0000;

const ENTRADAS: u32 = 512;
/// Palabras de órdenes de un envío, como mucho.
pub const PALABRAS: usize = 0x3000;
const PLAZO_US: u64 = 2_000_000;

/// Órdenes para un canal: métodos en el formato que lee el PBDMA.
#[derive(Default)]
pub struct Ordenes(pub Vec<u32>);

impl Ordenes {
    /// `datos` a partir de `metodo`, uno tras otro.
    pub fn poner(&mut self, subcanal: u32, metodo: u32, datos: &[u32]) {
        self.0.push(1 << 29 | (datos.len() as u32) << 16 | subcanal << 13 | metodo >> 2);
        self.0.extend_from_slice(datos);
    }
}

/// Lo que se mandó y todavía no termina.
struct Envio {
    semaforo: u32,
    /// Hasta dónde ocupa el búfer de órdenes.
    fin: u64,
}

pub struct Canal {
    pub id: u32,
    bloque: u64,
    pub espacio: Espacio,
    contexto: Contexto,
    /// Próxima entrada del anillo y próximo byte libre de las órdenes.
    puesto: u32,
    libre: u64,
    en_vuelo: Vec<Envio>,
    mandado: u32,
    cumplido: u32,
    /// Con privilegio: las órdenes de copia pueden dar direcciones físicas.
    privilegio: bool,
}

/// La lista de PFIFO del motor de gráficos.
pub struct Canales {
    familia: Familia,
    pub lista: u32,
    /// Dónde están los USERD de todos.
    userd: u64,
    /// Dos páginas que se turnan: PFIFO puede estar leyendo la otra.
    listas: u64,
    turno: u64,
    usados: u64,
    miembros: BTreeMap<u32, Miembro>,
}

/// Lo que pasó con un fallo de memoria.
#[derive(Clone, Copy, Debug)]
pub struct FalloMemoria {
    pub instancia: u64,
    pub direccion: u64,
}

impl Canales {
    pub fn nuevos(regs: &Registros, chip: &Chip, vram: &mut Vram, copias: &mut Copias, lista: u32) -> Result<Canales, Fallo> {
        let userd = copias.compartir(regs)?;
        let listas = vram.reservar(0x2000, 0x1000)?;
        Ok(Canales { familia: chip.familia, lista, userd, listas, turno: 0, usados: 1, miembros: BTreeMap::new() })
    }

    pub fn soltar(&self, vram: &mut Vram) {
        vram.liberar(self.listas, 0x2000);
    }

    /// Tras perderse PFIFO: la lista queda vacía hasta que cada canal vuelva.
    pub fn olvidar(&mut self, regs: &Registros, copias: &mut Copias) -> Result<(), Fallo> {
        self.miembros.clear();
        self.userd = copias.compartir(regs)?;
        Ok(())
    }

    fn actualizar(&mut self, regs: &Registros, copias: &mut Copias) -> Result<(), Fallo> {
        let mut canales: Vec<Miembro> = self.miembros.values().copied().collect();
        if copias.lista() == self.lista {
            copias.vecinos = canales.clone();
            canales.extend(copias.miembro_en(self.lista));
        }
        self.turno ^= 0x1000;
        copias::poner_lista(regs, self.familia, self.listas + self.turno, self.lista, &canales, self.familia >= Familia::Pascal)
    }

    /// Un canal nuevo, en marcha y vacío.
    pub fn abrir(
        &mut self,
        regs: &Registros,
        g: &Graficos,
        comunes: &Comunes,
        vram: &mut Vram,
        copias: &mut Copias,
        privilegio: bool,
    ) -> Result<Canal, Fallo> {
        let id = (0..copias::CANALES)
            .find(|i| self.usados & 1 << i == 0)
            .ok_or_else(|| Fallo::nuevo(Causa::Lleno, format!("ya hay {} canales de gráficos", copias::CANALES - 1)))?;
        let mut espacio = Espacio::nuevo(regs, &g.chip, vram)?;
        let bloque = match vram.reservar(BLOQUE, 0x1000) {
            Ok(b) => b,
            Err(f) => {
                espacio.soltar(vram);
                return Err(f);
            }
        };
        let contexto = (|| -> Result<Contexto, Fallo> {
            mmu::limpiar(vram, bloque, BLOQUE)?;
            let leer = Permisos { escribir: false, ..Permisos::COMUN };
            espacio.mapear(regs, vram, VIRTUAL + SEMAFORO, bloque + SEMAFORO, 0x1000, Permisos::COMUN)?;
            espacio.mapear(regs, vram, VIRTUAL + GPFIFO, bloque + GPFIFO, 0x1000, leer)?;
            espacio.mapear(regs, vram, VIRTUAL + EMPUJE, bloque + EMPUJE, LARGO_EMPUJE, leer)?;
            comunes.contexto(regs, g, vram, &mut espacio, bloque + INSTANCIA)
        })();
        let contexto = match contexto {
            Ok(c) => c,
            Err(f) => {
                vram.liberar(bloque, BLOQUE);
                espacio.soltar(vram);
                return Err(f);
            }
        };
        let mut c = Canal {
            id,
            bloque,
            espacio,
            contexto,
            puesto: 0,
            libre: 0,
            en_vuelo: Vec::new(),
            mandado: 0,
            cumplido: 0,
            privilegio,
        };
        self.usados |= 1 << id;
        if let Err(f) = self.poner_en_marcha(regs, &mut c, copias) {
            self.cerrar(regs, c, vram, copias);
            return Err(f);
        }
        Ok(c)
    }

    fn miembro(&self, c: &Canal) -> Miembro {
        Miembro { canal: c.id, instancia: c.bloque + INSTANCIA, userd: self.userd + u64::from(c.id) * copias::POR_CANAL }
    }

    fn poner_en_marcha(&mut self, regs: &Registros, c: &mut Canal, copias: &mut Copias) -> Result<(), Fallo> {
        let m = self.miembro(c);
        mem::rellenar(regs, m.userd, copias::POR_CANAL, 0);
        c.ramfc(regs, self.familia, m.userd);
        mem::escribir32(regs, c.bloque + SEMAFORO, c.mandado);
        (c.puesto, c.libre, c.cumplido) = (0, 0, c.mandado);
        c.en_vuelo.clear();
        c.espacio.invalidar(regs)?;
        let r = 0x80_0000 + c.id as usize * 8;
        if self.familia == Familia::Kepler {
            regs.cambiar32(r + 4, 0x000f_0000, self.lista << 16);
        }
        regs.escribir32(r, 0x8000_0000 | (m.instancia >> 12) as u32);
        regs.cambiar32(r + 4, 0x400, 0x400);
        self.miembros.insert(c.id, m);
        self.actualizar(regs, copias)
    }

    /// Saca el canal del motor. `false`: no salió solo y hay que reiniciar el
    /// motor para que lo suelte.
    pub fn parar(&mut self, regs: &Registros, c: &Canal, copias: &mut Copias) -> bool {
        let r = 0x80_0000 + c.id as usize * 8;
        if regs.leer32(r) & 0x8000_0000 == 0 {
            return true;
        }
        regs.cambiar32(r + 4, 0x800, 0x800);
        let grupo = if self.familia >= Familia::Pascal { 0x0100_0000 } else { 0 };
        regs.escribir32(0x00_2634, grupo | c.id);
        let salio = espera::hasta(PLAZO_US, || regs.leer32(0x00_2634) & 0x0010_0000 == 0);
        self.miembros.remove(&c.id);
        let lista = self.actualizar(regs, copias).is_ok();
        salio && lista
    }

    /// Lo da de baja en PFIFO, ya parado.
    pub fn desligar(&self, regs: &Registros, c: &Canal) {
        regs.escribir32(0x80_0000 + c.id as usize * 8, 0);
    }

    /// Lo suelta todo. El motor ya no lo está usando.
    pub fn cerrar(&mut self, regs: &Registros, mut c: Canal, vram: &mut Vram, copias: &mut Copias) {
        self.parar(regs, &c, copias);
        self.desligar(regs, &c);
        self.usados &= !(1 << c.id);
        c.contexto.soltar(vram);
        vram.liberar(c.bloque, BLOQUE);
        c.espacio.soltar(vram);
    }

    /// Lo vuelve a poner en marcha con el contexto inicial: lo que tenía
    /// mandado se perdió.
    pub fn rehacer(
        &mut self,
        regs: &Registros,
        g: &Graficos,
        comunes: &Comunes,
        vram: &Vram,
        copias: &mut Copias,
        c: &mut Canal,
    ) -> Result<(), Fallo> {
        comunes.rehacer(regs, g, vram, &c.contexto)?;
        self.poner_en_marcha(regs, c, copias)
    }

    /// Que PFIFO no meta a nadie en el motor mientras se reinicia.
    pub fn bloquear(&self, regs: &Registros, si: bool) {
        regs.cambiar32(0x00_2630, 1 << self.lista, if si { 1 << self.lista } else { 0 });
        if si {
            return;
        }
        // Olvida los fallos ya atendidos.
        if self.familia < Familia::Volta {
            regs.escribir32(0x00_262c, 1 << self.lista);
        }
    }

    /// El canal que tiene el motor, según PFIFO.
    pub fn en_el_motor(&self, regs: &Registros, motor: u32) -> Option<u32> {
        let v = regs.leer32(0x00_2640 + motor as usize * 8);
        let (ocupado, cambiando, guardando, cargando) = (v >> 31 & 1, v >> 15 & 1, v >> 14 & 1, v >> 13 & 1);
        let (anterior, siguiente) = (v & 0xfff, v >> 16 & 0xfff);
        if ocupado & cambiando == 1 {
            // Guardando y cargando a la vez: el que no termina es el que sale.
            return Some(if cargando == 1 && guardando == 0 { siguiente } else { anterior });
        }
        (cargando == 1).then_some(anterior)
    }

    /// Quién es el de ese bloque de instancia.
    pub fn de_instancia(&self, instancia: u64) -> Option<u32> {
        self.miembros.values().find(|m| m.instancia == instancia).map(|m| m.canal)
    }

    /// Los errores que PFIFO, sus PBDMA y la MMU tengan anotados: el texto, el
    /// fallo de memoria y los canales que nombran. Los deja leídos.
    pub fn errores(&self, regs: &Registros) -> (String, Option<FalloMemoria>, Vec<u32>) {
        let mut textos: Vec<String> = Vec::new();
        let mut memoria = None;
        let mut canales = Vec::new();
        let avisos = regs.leer32(0x00_2100) & !0xc000_0000;
        if avisos & 1 != 0 {
            textos.push(format!("no se pudo enlazar un canal ({:#x})", regs.leer32(0x00_252c) & 0xff));
        }
        if avisos & 0x100 != 0 {
            let v = regs.leer32(0x00_254c);
            textos.push(if v & 0xff == 0x0a {
                String::from("el motor no terminó de cambiar de contexto")
            } else {
                format!("planificador {v:#x}")
            });
        }
        if avisos & 0x0001_0000 != 0 {
            let v = regs.leer32(0x00_256c);
            textos.push(format!("cambio de canal {v:#010x}"));
            regs.escribir32(0x00_256c, v);
        }
        if avisos & 0x0800_0000 != 0 {
            textos.push(String::from("un fallo de memoria sin sitio donde anotarse"));
        }
        if self.familia == Familia::Volta {
            let v = regs.leer32(0x10_0e5c);
            if regs.leer32(0x10_0a20) & 0x8000_0000 != 0 && v & 0x8000_0000 != 0 {
                let alto = |r: usize| u64::from(regs.leer32(r)) << 32;
                let info = regs.leer32(0x10_0e54);
                let f = FalloMemoria {
                    instancia: alto(0x10_0e58) | u64::from(info & 0xffff_f000),
                    direccion: alto(0x10_0e50) | u64::from(regs.leer32(0x10_0e4c)),
                };
                textos.push(texto_fallo(&f, (v >> 16 & 0xf) as u8, v >> 20 & 1 != 0, v >> 8 & 0x7f, v >> 24 & 0x1f, v & 0x1f, info & 0x1ff));
                canales.extend(self.de_instancia(f.instancia));
                memoria = Some(f);
                regs.escribir32(0x10_0e60, 0x8000_0000);
            }
        } else if avisos & 0x1000_0000 != 0 {
            let unidades = regs.leer32(0x00_259c);
            for u in (0..32u32).filter(|u| unidades & 1 << u != 0) {
                let r = 0x00_2800 + u as usize * 0x10;
                let v = regs.leer32(r + 12);
                let f = FalloMemoria {
                    instancia: u64::from(regs.leer32(r)) << 12,
                    direccion: u64::from(regs.leer32(r + 8)) << 32 | u64::from(regs.leer32(r + 4)),
                };
                let texto = if self.familia == Familia::Pascal {
                    texto_fallo(&f, (v >> 16 & 7) as u8, v >> 20 & 1 != 0, v >> 8 & 0x7f, v >> 24 & 0x1f, v & 0x1f, u)
                } else {
                    texto_fallo(&f, (v >> 7 & 1) as u8, v >> 6 & 1 != 0, v >> 8 & 0x3f, v >> 24 & 0x1f, v & 0xf, u)
                };
                textos.push(texto);
                canales.extend(self.de_instancia(f.instancia));
                memoria = Some(f);
                regs.escribir32(0x00_259c, 1 << u);
            }
        }
        let pbdmas = regs.leer32(0x00_0204).count_ones().min(16) as usize;
        for p in 0..pbdmas {
            let base = 0x04_0000 + p * 0x2000;
            let (a, b) = (regs.leer32(base + 0x108), regs.leer32(base + 0x148));
            if a == 0 && b == 0 {
                continue;
            }
            let canal = regs.leer32(base + 0x120) & 0xfff;
            if self.miembros.contains_key(&canal) {
                canales.push(canal);
            }
            textos.push(format!(
                "PBDMA {p} canal {canal}: avisos {a:#010x}/{b:#010x}, método {:#010x} dato {:#010x}",
                regs.leer32(base + 0x0c0),
                regs.leer32(base + 0x0c4)
            ));
            if a != 0 {
                // El método que no entendió no se vuelve a intentar.
                regs.escribir32(base + 0x0c0, 0x8060_0008);
            }
            regs.escribir32(base + 0x108, a);
            regs.escribir32(base + 0x148, b);
        }
        regs.escribir32(0x00_2100, avisos);
        (textos.join("; "), memoria, canales)
    }
}

/// Un fallo de la MMU en palabras.
fn texto_fallo(f: &FalloMemoria, acceso: u8, del_centro: bool, cliente: u32, gpc: u32, razon: u32, unidad: u32) -> String {
    let que = match acceso {
        0 => "leer",
        1 => "escribir",
        2 | 4 => "operar",
        _ => "adelantar",
    };
    let por = match razon {
        0x00 => "sin tabla",
        0x01 => "tabla de otro tamaño",
        0x02 => "sin página",
        0x03 => "fuera del espacio",
        0x04 => "canal sin bloque de instancia",
        0x05 => "sin privilegio",
        0x06 => "página de solo lectura",
        0x07 => "página de solo escritura",
        0x0a => "memoria que ese motor no alcanza",
        0x0c => "formato que no va con esa página",
        _ => "otra razón",
    };
    let quien = if del_centro { format!("unidad central {cliente:#x}") } else { format!("GPC {gpc} unidad {cliente:#x}") };
    format!("fallo de memoria al {que} {:#x}: {por} ({razon:#x}), {quien}, motor {unidad:#x}, instancia {:#x}", f.direccion, f.instancia)
}

impl Canal {
    fn ramfc(&self, regs: &Registros, familia: Familia, userd: u64) {
        let inst = self.bloque + INSTANCIA;
        let w = |d: u64, v: u32| mem::escribir32(regs, inst + d, v);
        let volta = familia == Familia::Volta;
        // Lo que PFIFO guardó aquí del canal anterior (los punteros del
        // contexto y de las páginas van aparte).
        mem::rellenar(regs, inst, 0x200, 0);
        self.espacio.unir(regs, inst);
        let anillo = VIRTUAL + GPFIFO;
        w(0x08, userd as u32);
        w(0x0c, (userd >> 32) as u32);
        w(0x10, 0x0000_face);
        w(0x30, if volta { 0x7fff_f902 } else { 0xffff_f902 });
        w(0x48, anillo as u32);
        w(0x4c, (anillo >> 32) as u32 | ENTRADAS.trailing_zeros() << 16);
        w(0x84, 0x2040_0000);
        w(0x94, 0x3000_0fff);
        w(0xe4, if self.privilegio { 0x20 } else { 0 });
        w(0xe8, self.id);
        if volta {
            // El bit 16 de 0xac: tiene contexto gráfico.
            w(0xac, 0x0001_0000);
            w(0xf4, 0x1000 | if self.privilegio { 0x100 } else { 0 });
            w(0xf8, 0x1000_3080);
        } else {
            w(0x9c, 0x0000_0100);
            w(0xac, 0x0000_001f);
            w(0xb8, 0xf800_0000);
            w(0xf8, 0x1000_3080);
            w(0xfc, 0x1000_0010);
        }
    }

    /// Hasta qué envío terminó.
    pub fn cumplido(&mut self, regs: &Registros) -> u32 {
        let v = mem::leer32(regs, self.bloque + SEMAFORO);
        // El semáforo está donde el programa podría escribir: solo cuenta si
        // avanza dentro de lo mandado.
        if v.wrapping_sub(self.cumplido) <= self.mandado.wrapping_sub(self.cumplido) {
            self.cumplido = v;
        }
        let hecho = self.cumplido;
        let mandado = self.mandado;
        self.en_vuelo.retain(|e| mandado.wrapping_sub(e.semaforo) < mandado.wrapping_sub(hecho));
        hecho
    }

    pub fn mandado(&self) -> u32 {
        self.mandado
    }

    /// Si ese envío ya terminó.
    pub fn hecho(&mut self, regs: &Registros, envio: u32) -> bool {
        let c = self.cumplido(regs);
        self.mandado.wrapping_sub(envio) >= self.mandado.wrapping_sub(c)
    }

    /// Da por terminado todo, porque se perdió.
    pub fn perder(&mut self) {
        self.cumplido = self.mandado;
        self.en_vuelo.clear();
    }

    /// Sitio seguido para `largo` bytes de órdenes; espera a que se vacíe.
    fn sitio(&mut self, regs: &Registros, largo: u64) -> Result<u64, Fallo> {
        let mut hallado = None;
        let hubo = espera::hasta(PLAZO_US, || {
            self.cumplido(regs);
            if self.en_vuelo.len() >= ENTRADAS as usize - 2 {
                return false;
            }
            // Lo ocupado va desde el fin del último terminado hasta `libre`.
            let Some(primero) = self.en_vuelo.first() else {
                self.libre = 0;
                hallado = Some(0);
                return true;
            };
            let inicio = primero.fin >> 32;
            let sigue = if self.libre >= inicio && self.libre + largo <= LARGO_EMPUJE {
                Some(self.libre)
            } else if self.libre >= inicio {
                (largo < inicio).then_some(0)
            } else {
                (self.libre + largo < inicio).then_some(self.libre)
            };
            hallado = sigue;
            sigue.is_some()
        });
        match hallado {
            Some(d) if hubo => Ok(d),
            _ => Err(Fallo::plazo("el canal no vacía su cola de órdenes")),
        }
    }

    /// Manda las órdenes y, al final, que escriba el semáforo. Da el número del
    /// envío.
    pub fn mandar(&mut self, regs: &Registros, vram: &Vram, userd: u64, volta: bool, ordenes: &[u32]) -> Result<u32, Fallo> {
        if ordenes.len() > PALABRAS {
            return Err(Fallo::nuevo(Causa::Argumento, format!("{} palabras de órdenes en un envío: caben {PALABRAS}", ordenes.len())));
        }
        let numero = self.mandado.wrapping_add(1);
        let semaforo = VIRTUAL + SEMAFORO;
        let mut todo = Ordenes(Vec::with_capacity(ordenes.len() + 5));
        todo.0.extend_from_slice(ordenes);
        // Semáforo del PBDMA: espera a que el motor quede quieto y escribe 4
        // bytes.
        todo.poner(0, 0x10, &[(semaforo >> 32) as u32, semaforo as u32, numero, 2 | 1 << 24]);
        let largo = todo.0.len() as u64 * 4;
        let donde = self.sitio(regs, largo)?;
        let bytes: Vec<u8> = todo.0.iter().flat_map(|p| p.to_le_bytes()).collect();
        mmu::volcar(vram, self.bloque + EMPUJE + donde, &bytes)?;
        let entrada = VIRTUAL + EMPUJE + donde | (largo / 4) << 42;
        mmu::escribir64(regs, self.bloque + GPFIFO + u64::from(self.puesto) * 8, entrada);
        mem::asentar(regs)?;
        self.puesto = (self.puesto + 1) % ENTRADAS;
        self.libre = donde + largo;
        // Arriba, dónde empieza; abajo, dónde acaba.
        self.en_vuelo.push(Envio { semaforo: numero, fin: donde << 32 | self.libre });
        self.mandado = numero;
        let put = userd + u64::from(self.id) * copias::POR_CANAL + 0x8c;
        if volta {
            mem::escribir32(regs, put, self.puesto);
            mem::asentar(regs)?;
            regs.escribir32(0x81_0090, self.id);
        } else {
            mmu::volcar(vram, put, &self.puesto.to_le_bytes())?;
        }
        Ok(numero)
    }
}

impl Canales {
    pub fn mandar(&self, regs: &Registros, vram: &Vram, c: &mut Canal, ordenes: &[u32]) -> Result<u32, Fallo> {
        c.mandar(regs, vram, self.userd, self.familia == Familia::Volta, ordenes)
    }
}
