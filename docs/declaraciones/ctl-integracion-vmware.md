---
id: ctl-integracion-vmware
tipo: declaracion
capa: pieza
codigo: usuario/controladores/integracion/vmware
depende_de: [biblioteca, controlador, comun, comun-rutas]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-integracion-vmware

La integración con VMware, por el canal `vmware` de [ctl-buses-vmware](ctl-buses-vmware.md).
[integracion](integracion.md); datos en [I-084](../investigacion/externa/I-084.md).

## Qué hace y qué promete
- Portapapeles de texto, por la puerta trasera (se consulta cada segundo).
- Carpetas compartidas (HGFS versión 3), como sistemas de archivos.
- Tamaño de la ventana: se anuncia y sigue `Resolution_Set` y `DisplayTopology_Set`.
- Arrastrar del anfitrión al huésped: protocolo 4 de arrastrar y un servidor HGFS que no
  toca disco; cada archivo sale como sucesos hacia `Recibidos` y las carpetas quedan
  aplanadas en el nombre.

## Dónde tener más cuidado
- El anfitrión es el que escribe en el servidor HGFS: solo bajo la carpeta de la copia en
  curso, con nombres válidos y de corrido.
- Nada se arrastra sin sesión abierta.

### Lo que falta
- No se anuncia la versión nueva de copiar y pegar, para que siga sirviendo el portapapeles
  de texto de la puerta trasera: ni imágenes ni archivos por portapapeles.
- Arrastrar hacia el anfitrión, y el protocolo 3 de arrastrar.
- El servidor HGFS solo atiende la versión 3 (con cabecera vieja o con sesión); las
  operaciones 1 y 2 se contestan como no soportadas.
- El puntero del huésped no sigue al anfitrión durante el arrastre: no hay dónde soltar salvo
  la ventana entera.
- Sin compilar ni probar.

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna: no se ha compilado ni probado.
