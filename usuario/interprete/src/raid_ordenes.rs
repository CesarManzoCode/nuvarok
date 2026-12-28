//! La orden `raid`: los volúmenes que hizo el firmware con varios discos.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use entorno::ancla::{VolumenRaid, opcion_raid};

use crate::archivos_ordenes::tamano;
use crate::shell::{Es, Hecho, Shell};

const OPCIONES: [(&str, u32); 3] =
    [("--incompleto", opcion_raid::INCOMPLETO), ("--leer", opcion_raid::SOLO_LECTURA), ("--forzar", opcion_raid::FORZAR)];

fn numero(t: &str) -> Result<u32, String> {
    t.parse().map_err(|_| format!("«{}» no es un número", t))
}

impl Shell {
    pub fn orden_raid(&mut self, args: &[String], es: &mut Es) -> Hecho {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        match args[..] {
            [] | ["ver"] => self.raid_ver(es),
            ["armar", ref resto @ ..] => self.raid_armar(resto, es),
            ["soltar", cual] => {
                let v = self.volumen_armado(cual)?;
                self.ancla.raid_soltar(v.nodo).map_err(|f| f.to_string())?;
                self.linea(es, &format!("«{}» suelto: sus discos quedaron cerrados", v.nombre));
                Ok(())
            }
            ["agregar", cual, disco] => {
                let v = self.volumen_armado(cual)?;
                let id = numero(disco)?;
                let discos = self.ancla.discos().map_err(|f| f.to_string())?;
                let d = discos.iter().find(|d| d.id == id).ok_or_else(|| format!("no hay disco {} (ver «discos»)", id))?;
                self.consola.confirmar(&format!(
                    "El disco {} «{}» ({}) pasa a ser del RAID de «{}»: se pierde TODO lo que tiene.",
                    d.id,
                    d.nombre,
                    tamano(d.bytes()),
                    v.nombre
                ))?;
                self.ancla.raid_agregar(v.nodo, id).map_err(|f| f.to_string())?;
                self.linea(es, "disco sumado: rehace lo que falte o queda de repuesto (ver «raid»)");
                Ok(())
            }
            ["sacar", cual, miembro] => {
                let v = self.volumen_armado(cual)?;
                let m = numero(miembro)?;
                self.consola.confirmar(&format!("El miembro {} de «{}» se da por fallido y deja de guardar sus datos.", m, v.nombre))?;
                self.ancla.raid_sacar(v.nodo, m).map_err(|f| f.to_string())?;
                self.linea(es, "miembro fuera");
                Ok(())
            }
            ["comprobar", cual] | ["comprobar", cual, "--reparar"] => {
                let v = self.volumen_armado(cual)?;
                self.ancla.raid_comprobar(v.nodo, args.len() == 3).map_err(|f| f.to_string())?;
                self.linea(es, "empezó; cómo va se ve con «raid»");
                Ok(())
            }
            _ => Err(String::from("ver «ayuda raid»")),
        }
    }

    fn raid_ver(&self, es: &mut Es) -> Hecho {
        let (grupos, fallos) = self.ancla.raid().map_err(|f| f.to_string())?;
        if grupos.is_empty() {
            self.linea(es, "no hay volúmenes de RAID hechos por el firmware");
        }
        for g in &grupos {
            let discos: Vec<String> = g.discos.iter().map(|(id, nombre)| format!("{} «{}»", id, nombre)).collect();
            self.linea(es, &format!("{} en los discos {}", g.formato, discos.join(", ")));
            if !g.fallo.is_empty() {
                self.linea(es, &format!("  no se pudo leer: {}", g.fallo));
            }
            if !g.repuestos.is_empty() {
                self.linea(es, &format!("  de repuesto: {}", g.repuestos.join(", ")));
            }
            for v in &g.volumenes {
                let armado = if v.armado { format!("armado, es el disco {}", v.disco) } else { String::from("sin armar") };
                let solo = if v.solo_lectura { ", solo lectura" } else { "" };
                self.linea(es, &format!("  «{}»  {}  {}  {}  ({}{})", v.nombre, v.nivel, tamano(v.bytes), v.estado, armado, solo));
                if v.trabajando && v.total != 0 {
                    self.linea(es, &format!("    va en {} %", u128::from(v.hecho) * 100 / u128::from(v.total)));
                }
                for l in &v.lugares {
                    self.linea(es, &format!("    {}", l));
                }
            }
        }
        for f in &fallos {
            self.linea(es, &format!("no se pudo mirar: {}", f));
        }
        Ok(())
    }

    fn raid_armar(&self, resto: &[&str], es: &mut Es) -> Hecho {
        let mut opciones = 0;
        let mut cual = None;
        for &a in resto {
            match OPCIONES.iter().find(|o| o.0 == a) {
                Some(o) => opciones |= o.1,
                None if a.starts_with("--") || cual.is_some() => return Err(String::from("ver «ayuda raid»")),
                None => cual = Some(a),
            }
        }
        let (grupos, _) = self.ancla.raid().map_err(|f| f.to_string())?;
        // Sin decir cuál, todo lo que esté por armar.
        let elegidos: Vec<(u32, &str)> = grupos
            .iter()
            .filter(|g| g.volumenes.iter().any(|v| !v.armado && cual.is_none_or(|c| c == v.nombre)))
            .filter_map(|g| Some((g.discos.first()?.0, cual.unwrap_or(""))))
            .collect();
        match (elegidos.len(), cual) {
            (0, Some(c)) => return Err(format!("no hay un volumen «{}» sin armar (ver «raid»)", c)),
            (0, None) => return Err(String::from("no hay volúmenes por armar (ver «raid»)")),
            (2.., Some(c)) => return Err(format!("hay varios volúmenes «{}» en grupos distintos: con «raid armar», sin nombre, se arman todos", c)),
            _ => {}
        }
        if opciones & opcion_raid::FORZAR != 0 {
            self.consola.confirmar("Lo que se estaba escribiendo cuando falló puede quedar mal, sin aviso.")?;
        }
        for (disco, volumen) in elegidos {
            for t in self.ancla.raid_armar(disco, volumen, opciones).map_err(|f| f.to_string())? {
                self.linea(es, &t);
            }
        }
        self.linea(es, "ya están en «discos»; se montan con «montar»");
        Ok(())
    }

    /// Un volumen armado, por su nombre o por el número de disco que tiene.
    fn volumen_armado(&self, cual: &str) -> Result<VolumenRaid, String> {
        let (grupos, _) = self.ancla.raid().map_err(|f| f.to_string())?;
        let id: Option<u32> = cual.parse().ok();
        let mut hay: Vec<VolumenRaid> = Vec::new();
        for g in &grupos {
            let suyos = g.volumenes.iter().filter(|v| v.armado && (v.nombre == cual || id == Some(v.disco)));
            hay.extend(suyos.cloned());
        }
        match hay.len() {
            0 => Err(format!("no hay un volumen armado «{}» (ver «raid»)", cual)),
            1 => Ok(hay.remove(0)),
            _ => Err(format!("hay varios volúmenes «{}»: diga el número de disco (ver «raid»)", cual)),
        }
    }
}
