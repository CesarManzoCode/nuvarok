---
id: ctl-plataforma-huella-secugen
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/huella-secugen
depende_de: [lector-huella, huella, controlador, biblioteca]
decisiones: [D-011, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-huella-secugen

El SecuGen Hamster Pro 20. Investigación: [I-118](../investigacion/externa/I-118.md).

## Qué hace y qué promete
USB `1162:2200`. El controlador entrega imágenes; [lector-huella](lector-huella.md) registra, verifica e identifica con [huella](huella.md). La huella es la plantilla: se guarda fuera (Exportar e Importar).

- Detecta el dedo contra un cuadro vacío, reduce a 300x400 y corrige con la referencia de fábrica.

## Se toca libremente
Textos y plazos.

## No tocar sin revisar
- Las órdenes y secuencias son las del aparato (I-118): no cambiarlas sin la fuente.

## Dónde tener más cuidado
- El umbral de coincidencia no está medido con este sensor (ver [huella](huella.md)).
- Sondear el dedo lee un cuadro de 657 KB cada 200 ms mientras hay una operación.

## Pruebas
Ninguna: nada se compiló ni se probó, ni con el aparato.

## Lo que falta
- La compensación por regiones y el realce de bordes que hace el controlador de la fuente (no se aplican: la imagen queda menos pareja).
- Probarlo con el aparato.
