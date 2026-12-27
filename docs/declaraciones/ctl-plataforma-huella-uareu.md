---
id: ctl-plataforma-huella-uareu
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/huella-uareu
depende_de: [lector-huella, huella, controlador, biblioteca, cripto]
decisiones: [D-011, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-huella-uareu

Los DigitalPersona U.are.U 4000 y 4000B y los lectores de Microsoft con el mismo sensor. Investigación: [I-118](../investigacion/externa/I-118.md).

## Qué hace y qué promete
USB `045e:00bb`, `00bc`, `00bd`, `00ca`, `05ba:0007`, `0008`, `000a` (solo la interfaz de fabricante). El controlador entrega imágenes; [lector-huella](lector-huella.md) registra, verifica e identifica con [huella](huella.md). La huella es la plantilla: se guarda fuera (Exportar e Importar).

- Contesta el desafío AES del `045e:00ca` y abre las imágenes que vienen cifradas.

## Se toca libremente
Textos y plazos.

## No tocar sin revisar
- Las órdenes y secuencias son las del aparato (I-118): no cambiarlas sin la fuente.

## Dónde tener más cuidado
- El umbral de coincidencia no está medido con este sensor (ver [huella](huella.md)).

## Pruebas
Ninguna: nada se compiló ni se probó, ni con el aparato.

## Lo que falta
- Los avisos de dedo se esperan sin plazo: un sensor mudo se ve como que nadie pone el dedo.
- Probarlo con el aparato.
