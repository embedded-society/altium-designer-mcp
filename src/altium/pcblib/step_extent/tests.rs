use super::*;

const MM: &str = "#90=( GEOMETRIC_REPRESENTATION_CONTEXT(3) GLOBAL_UNIT_ASSIGNED_CONTEXT((#91)) \
                  REPRESENTATION_CONTEXT('','') );\n\
                  #91=( LENGTH_UNIT() NAMED_UNIT(*) SI_UNIT(.MILLI.,.METRE.) );\n";

/// A Part 21 file around `data` (entity lines), in millimetres unless
/// `data` brings its own context #90.
fn step(data: &str) -> Vec<u8> {
    let units = if data.contains("#90=") { "" } else { MM };
    format!(
        "ISO-10303-21;\nHEADER;\nFILE_DESCRIPTION(('test'),'2;1');\nENDSEC;\nDATA;\n{data}{units}ENDSEC;\nEND-ISO-10303-21;\n"
    )
    .into_bytes()
}

/// A straight edge between two points, in a brep representation #10.
const BOX_EDGE: &str = "#1=CARTESIAN_POINT('',(-1.,-2.,0.));\n\
     #2=CARTESIAN_POINT('',(3.,4.,5.));\n\
     #3=VERTEX_POINT('',#1);\n\
     #4=VERTEX_POINT('',#2);\n\
     #5=EDGE_CURVE('',#3,#4,#6,.T.);\n\
     #6=LINE('',#1,#7);\n\
     #7=VECTOR('',#8,1.);\n\
     #8=DIRECTION('',(1.,0.,0.));\n\
     #10=ADVANCED_BREP_SHAPE_REPRESENTATION('',(#5),#90);\n";

fn assert_extent(got: Option<Extent>, min: [f64; 3], max: [f64; 3]) {
    let got = got.expect("extent");
    for k in 0..3 {
        assert!(
            (got.min[k] - min[k]).abs() < 1e-9 && (got.max[k] - max[k]).abs() < 1e-9,
            "axis {k}: got {:?}..{:?}, want {min:?}..{max:?}",
            got.min,
            got.max
        );
    }
}

#[test]
fn vertices_bound_a_straight_edge() {
    assert_extent(
        model_extent(&step(BOX_EDGE), 0.0),
        [-1.0, -2.0, 0.0],
        [3.0, 4.0, 5.0],
    );
}

#[test]
fn the_body_rotation_turns_the_box() {
    // (x, y) -> (-y, x)
    assert_extent(
        model_extent(&step(BOX_EDGE), 90.0),
        [-4.0, -1.0, 0.0],
        [2.0, 3.0, 5.0],
    );
}

/// A circle of radius 2 about (1, 0, 0) in the XY plane, as edge #5 between
/// vertices #3 and #4, with `sense` as its `same_sense` flag.
fn circle(start: [f64; 2], end: [f64; 2], sense: &str) -> Vec<u8> {
    step(&format!(
        "#1=CARTESIAN_POINT('',({},{},0.));\n\
         #2=CARTESIAN_POINT('',({},{},0.));\n\
         #3=VERTEX_POINT('',#1);\n\
         #4=VERTEX_POINT('',#2);\n\
         #5=EDGE_CURVE('',#3,#4,#6,.{sense}.);\n\
         #6=CIRCLE('',#7,2.);\n\
         #7=AXIS2_PLACEMENT_3D('',#8,#9,#11);\n\
         #8=CARTESIAN_POINT('',(1.,0.,0.));\n\
         #9=DIRECTION('',(0.,0.,1.));\n\
         #11=DIRECTION('',(1.,0.,0.));\n\
         #10=ADVANCED_BREP_SHAPE_REPRESENTATION('',(#5),#90);\n",
        start[0], start[1], end[0], end[1]
    ))
}

#[test]
fn a_full_circle_reaches_its_radius_on_every_side() {
    let full = step(
        "#1=CARTESIAN_POINT('',(3.,0.,0.));\n\
         #3=VERTEX_POINT('',#1);\n\
         #5=EDGE_CURVE('',#3,#3,#12,.T.);\n\
         #12=SURFACE_CURVE('',#6,(#13),.CURVE_3D.);\n\
         #13=PCURVE('',#14,#15);\n\
         #14=PLANE('',#7);\n\
         #15=DEFINITIONAL_REPRESENTATION('',(#16),#17);\n\
         #16=CARTESIAN_POINT('',(99.,99.));\n\
         #17=( GEOMETRIC_REPRESENTATION_CONTEXT(2) PARAMETRIC_REPRESENTATION_CONTEXT() REPRESENTATION_CONTEXT('','') );\n\
         #6=CIRCLE('',#7,2.);\n\
         #7=AXIS2_PLACEMENT_3D('',#8,#9,#11);\n\
         #8=CARTESIAN_POINT('',(1.,0.,0.));\n\
         #9=DIRECTION('',(0.,0.,1.));\n\
         #11=DIRECTION('',(1.,0.,0.));\n\
         #10=ADVANCED_BREP_SHAPE_REPRESENTATION('',(#5),#90);\n",
    );
    // the circle sits inside a SURFACE_CURVE, and its 2D pcurve is ignored
    assert_extent(model_extent(&full, 0.0), [-1.0, -2.0, 0.0], [3.0, 2.0, 0.0]);
}

#[test]
fn an_arc_reaches_only_the_extremes_inside_its_span() {
    let r = std::f64::consts::SQRT_2;
    // from -45 to +45 degrees about (1, 0): passes the +x extreme only
    assert_extent(
        model_extent(&circle([1.0 + r, -r], [1.0 + r, r], "T"), 0.0),
        [1.0 + r, -r, 0.0],
        [3.0, r, 0.0],
    );
    // the same vertices against the curve's sense: the long way round
    assert_extent(
        model_extent(&circle([1.0 + r, -r], [1.0 + r, r], "F"), 0.0),
        [-1.0, -2.0, 0.0],
        [1.0 + r, 2.0, 0.0],
    );
}

#[test]
fn spline_control_points_bound_the_curve() {
    let data = step(
        "#1=CARTESIAN_POINT('',(0.,0.,0.));\n\
         #2=CARTESIAN_POINT('',(4.,0.,0.));\n\
         #20=CARTESIAN_POINT('',(2.,3.,0.));\n\
         #3=VERTEX_POINT('',#1);\n\
         #4=VERTEX_POINT('',#2);\n\
         #5=EDGE_CURVE('',#3,#4,#6,.T.);\n\
         #6=B_SPLINE_CURVE_WITH_KNOTS('',2,(#1,#20,#2),.UNSPECIFIED.,.F.,.F.,(3,3),(0.,1.),.UNSPECIFIED.);\n\
         #7=EDGE_CURVE('',#3,#4,#8,.T.);\n\
         #8=( BOUNDED_CURVE() B_SPLINE_CURVE(2,(#1,#21,#2),.UNSPECIFIED.,.F.,.F.) \
              B_SPLINE_CURVE_WITH_KNOTS((3,3),(0.,1.),.UNSPECIFIED.) CURVE() GEOMETRIC_REPRESENTATION_ITEM() \
              RATIONAL_B_SPLINE_CURVE((1.,1.,1.)) REPRESENTATION_ITEM('') );\n\
         #21=CARTESIAN_POINT('',(2.,-1.,0.));\n\
         #10=ADVANCED_BREP_SHAPE_REPRESENTATION('',(#5,#7),#90);\n",
    );
    // the plain spline's middle point, and the rational one's (a complex entity)
    assert_extent(model_extent(&data, 0.0), [0.0, -1.0, 0.0], [4.0, 3.0, 0.0]);
}

#[test]
fn an_assembly_places_its_parts() {
    // part #20 (a unit box edge) placed in assembly #10 at (10, 0, 0), turned 90 degrees
    let data = step(
        "#1=CARTESIAN_POINT('',(0.,0.,0.));\n\
         #2=CARTESIAN_POINT('',(1.,1.,1.));\n\
         #3=VERTEX_POINT('',#1);\n\
         #4=VERTEX_POINT('',#2);\n\
         #5=EDGE_CURVE('',#3,#4,#6,.T.);\n\
         #6=LINE('',#1,#7);\n\
         #7=VECTOR('',#8,1.);\n\
         #8=DIRECTION('',(1.,0.,0.));\n\
         #20=ADVANCED_BREP_SHAPE_REPRESENTATION('',(#5),#90);\n\
         #10=SHAPE_REPRESENTATION('',(#40),#90);\n\
         #30=( REPRESENTATION_RELATIONSHIP('','',#20,#10) \
               REPRESENTATION_RELATIONSHIP_WITH_TRANSFORMATION(#31) SHAPE_REPRESENTATION_RELATIONSHIP() );\n\
         #31=ITEM_DEFINED_TRANSFORMATION('','',#40,#41);\n\
         #40=AXIS2_PLACEMENT_3D('',#42,$,$);\n\
         #42=CARTESIAN_POINT('',(0.,0.,0.));\n\
         #41=AXIS2_PLACEMENT_3D('',#43,#44,#45);\n\
         #43=CARTESIAN_POINT('',(10.,0.,0.));\n\
         #44=DIRECTION('',(0.,0.,1.));\n\
         #45=DIRECTION('',(0.,1.,0.));\n",
    );
    assert_extent(model_extent(&data, 0.0), [9.0, 0.0, 0.0], [10.0, 1.0, 1.0]);
}

#[test]
fn a_mapped_item_places_its_representation() {
    let data = step(
        "#1=CARTESIAN_POINT('',(0.,0.,0.));\n\
         #2=CARTESIAN_POINT('',(1.,1.,1.));\n\
         #3=VERTEX_POINT('',#1);\n\
         #4=VERTEX_POINT('',#2);\n\
         #5=EDGE_CURVE('',#3,#4,#6,.T.);\n\
         #6=LINE('',#1,#7);\n\
         #7=VECTOR('',#8,1.);\n\
         #8=DIRECTION('',(1.,0.,0.));\n\
         #20=ADVANCED_BREP_SHAPE_REPRESENTATION('',(#5),#90);\n\
         #10=SHAPE_REPRESENTATION('',(#50),#90);\n\
         #50=MAPPED_ITEM('',#51,#53);\n\
         #51=REPRESENTATION_MAP(#52,#20);\n\
         #52=AXIS2_PLACEMENT_3D('',#1,$,$);\n\
         #53=AXIS2_PLACEMENT_3D('',#54,$,$);\n\
         #54=CARTESIAN_POINT('',(7.,0.,5.));\n",
    );
    // The map defines a reusable part. Only the placed instance contributes.
    assert_extent(model_extent(&data, 0.0), [7.0, 0.0, 5.0], [8.0, 1.0, 6.0]);
}

#[test]
fn incomplete_or_excessively_nested_data_does_not_give_a_partial_box() {
    let nested = format!(
        "{BOX_EDGE}#29=GROUP({}1{});",
        "(".repeat(64),
        ")".repeat(64)
    );
    assert!(model_extent(&step(&nested), 0.0).is_none());
    assert!(model_extent(&step(&format!("{BOX_EDGE}missing entity")), 0.0).is_none());
    assert!(model_extent(&step(&BOX_EDGE.replace("3.,4.", "1E400,4.")), 0.0).is_none());
}

#[test]
fn assembly_cycles_have_no_extent() {
    let cycle = "#21=SHAPE_REPRESENTATION_RELATIONSHIP('','',#10,#22);
                 #22=SHAPE_REPRESENTATION('',(),#90);
                 #23=SHAPE_REPRESENTATION_RELATIONSHIP('','',#22,#10);";
    assert!(model_extent(&step(&format!("{BOX_EDGE}{cycle}")), 0.0).is_none());
}

#[test]
fn inches_convert_to_millimetres() {
    let data = step(&format!(
        "{BOX_EDGE}#90=( GEOMETRIC_REPRESENTATION_CONTEXT(3) GLOBAL_UNIT_ASSIGNED_CONTEXT((#92)) \
         REPRESENTATION_CONTEXT('','') );\n\
         #92=( CONVERSION_BASED_UNIT('INCH',#93) LENGTH_UNIT() NAMED_UNIT(#95) );\n\
         #93=LENGTH_MEASURE_WITH_UNIT(LENGTH_MEASURE(25.4),#94);\n\
         #94=( LENGTH_UNIT() NAMED_UNIT(*) SI_UNIT(.MILLI.,.METRE.) );\n\
         #95=DIMENSIONAL_EXPONENTS(1.,0.,0.,0.,0.,0.,0.);\n"
    ));
    assert_extent(
        model_extent(&data, 0.0),
        [-25.4, -50.8, 0.0],
        [76.2, 101.6, 127.0],
    );
}

#[test]
fn metres_convert_to_millimetres() {
    let data = step(&format!(
        "{BOX_EDGE}#90=( GEOMETRIC_REPRESENTATION_CONTEXT(3) GLOBAL_UNIT_ASSIGNED_CONTEXT((#91)) \
         REPRESENTATION_CONTEXT('','') );\n\
         #91=( LENGTH_UNIT() NAMED_UNIT(*) SI_UNIT($,.METRE.) );\n"
    ));
    assert_extent(
        model_extent(&data, 0.0),
        [-1000.0, -2000.0, 0.0],
        [3000.0, 4000.0, 5000.0],
    );
}

#[test]
fn comments_and_quoted_text_do_not_confuse_the_parser() {
    let data = step(&format!(
        "/* a comment; with #99=CARTESIAN_POINT('',(50.,50.,50.)); inside */\n\
         #98=PRODUCT('it''s; #97=VERTEX_POINT','name','',());\n{BOX_EDGE}"
    ));
    assert_extent(model_extent(&data, 0.0), [-1.0, -2.0, 0.0], [3.0, 4.0, 5.0]);
}

#[test]
fn anything_else_gives_none() {
    assert_eq!(model_extent(b"", 0.0), None);
    assert_eq!(model_extent(b"solid stl\nendsolid\n", 0.0), None);
    // a STEP file without geometry
    assert_eq!(model_extent(&step(""), 0.0), None);
    // cut off mid-entity
    let mut cut = step(BOX_EDGE);
    cut.truncate(cut.len() / 2);
    assert_eq!(model_extent(&cut, 0.0), None);
}

#[test]
fn polygon_loops_polylines_and_both_spline_encodings_bound_the_model() {
    for entity in [
        "POLY_LOOP('',(#1,#2,#3))",
        "POLYLINE('',(#1,#2,#3))",
        "B_SPLINE_CURVE('',2,(#1,#2,#3),.UNSPECIFIED.,.F.,.F.)",
        "(B_SPLINE_CURVE(2,(#1,#2,#3),.UNSPECIFIED.,.F.,.F.) REPRESENTATION_ITEM(''))",
    ] {
        let data = step(&format!(
            "#1=CARTESIAN_POINT('',(1.,2.,3.));
             #2=CARTESIAN_POINT('',(8.,-3.,6.));
             #3=CARTESIAN_POINT('',(3.,7.,-4.));
             #4={entity};
             #5=SHAPE_REPRESENTATION('',(#4),#90);"
        ));
        assert_extent(model_extent(&data, 0.0), [1., -3., -4.], [8., 7., 6.]);
        assert_extent(model_extent(&data, 90.0), [-7., 1., -4.], [3., 8., 6.]);
    }
}

#[test]
fn optional_extent_rejects_bad_geometry_without_losing_other_edges() {
    assert!(model_extent(&step(BOX_EDGE), f64::NAN).is_none());
    for tail in ["/* unfinished", "#1=CARTESIAN_POINT('',(9.,9.,9.));"] {
        assert!(model_extent(&step(&format!("{BOX_EDGE}{tail}")), 0.0).is_none());
    }
    for invalid in ["(1.,2.)", "(1.,$,2.)"] {
        let data = step(&BOX_EDGE.replace("(3.,4.,5.)", invalid));
        assert_extent(model_extent(&data, 0.0), [-1., -2., 0.], [-1., -2., 0.]);
        let text =
            format!("{BOX_EDGE}#30=DIRECTION('',{invalid});#31=AXIS2_PLACEMENT_3D('',#1,#30,$);");
        let entities = parse_data(std::str::from_utf8(&step(&text)).unwrap()).unwrap();
        assert!(entities.placement(31).is_none());
    }
    let text = format!("{BOX_EDGE}#20=AXIS2_PLACEMENT_3D('',#1,#8,$);");
    let entities = parse_data(std::str::from_utf8(&step(&text)).unwrap()).unwrap();
    let frame = entities.placement(20).unwrap();
    for (got, expected) in frame.apply([1., 2., 3.]).into_iter().zip([2., -1., 2.]) {
        assert!((got - expected).abs() < 1e-9);
    }
}

#[test]
fn conversion_based_units_use_the_supplied_factor_or_fall_back_to_mm() {
    for (factor, scale) in [
        ("25.4", 25.4),
        ("LENGTH_MEASURE(25.4)", 25.4),
        ("LENGTH_MEASURE($)", 1.0),
        ("$", 1.0),
    ] {
        let data = step(&format!(
            "{BOX_EDGE}
            #90=GLOBAL_UNIT_ASSIGNED_CONTEXT((#91));
            #91=( LENGTH_UNIT() NAMED_UNIT(*) CONVERSION_BASED_UNIT('INCH',#92) );
            #92=LENGTH_MEASURE_WITH_UNIT({factor},#93);
            #93=( LENGTH_UNIT() NAMED_UNIT(*) SI_UNIT(.MILLI.,.METRE.) );"
        ));
        assert_extent(
            model_extent(&data, 0.0),
            [-scale, -2. * scale, 0.],
            [3. * scale, 4. * scale, 5. * scale],
        );
    }
}

#[test]
fn an_unplaced_mapped_part_invalidates_the_box_instead_of_skipping_it() {
    // A valid item at the root must not hide a missing target placement.
    let model = step(&format!(
        "{BOX_EDGE}
        #20=SHAPE_REPRESENTATION('',(#3,#50),#90);
        #50=MAPPED_ITEM('',#51,#53);
        #51=REPRESENTATION_MAP(#52,#10);
        #52=AXIS2_PLACEMENT_3D('',#1,$,$);"
    ));
    assert!(model_extent(&model, 0.0).is_none());
}

#[test]
fn broken_curve_metadata_preserves_valid_vertex_bounds() {
    for record in [
        "#12=SURFACE_CURVE('',#12,$,$);",
        "#12=CIRCLE('',#99,10.);",
        "#12=(REPRESENTATION_ITEM('') CURVE());",
    ] {
        let data = step(&format!(
            "{BOX_EDGE}
            {record}
            #13=EDGE_CURVE('',#3,#4,#12,.T.);
            #14=SHAPE_REPRESENTATION('',(#10,#13),#90);
            #15=REPRESENTATION_RELATIONSHIP('','',$,$);"
        ));
        assert_extent(model_extent(&data, 0.0), [-1., -2., 0.], [3., 4., 5.]);
    }
}
